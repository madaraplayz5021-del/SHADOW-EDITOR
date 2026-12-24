#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod audio;
mod home;
mod media;
mod timeline;
use eframe::egui::{self, vec2, Color32, Key, Sense};
use media::{probe, tool, video_graph, work_dir, Clip, Label};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver};
use std::time::Instant;

const FPS: u32 = 24;
type State = (Vec<Clip>, Vec<audio::Sound>, Vec<timeline::Over>);
fn log_path() -> std::path::PathBuf { std::env::temp_dir().join("shadow-editor-export.log") }

struct Player { video: Child, frames: Receiver<Vec<u8>>, clip: usize, from: f32, clock: Option<Instant>, shown: u32 }
impl Drop for Player {
    fn drop(&mut self) {
        for c in [&mut self.video] { let _ = c.kill(); let _ = c.wait(); }
    }
}

#[derive(Default)]
struct App {
    bin: Vec<Clip>, clips: Vec<Clip>, undo: Vec<State>, redo: Vec<State>, overs: Vec<timeline::Over>, over: Option<usize>, magnet: bool, snap: bool, markers: Vec<f32>, sounds: Vec<audio::Sound>, snd: Option<usize>, live: Option<audio::Live>, recording: Option<(Child, String, f32)>, waves: std::collections::HashMap<String, audio::Peaks>, drag: Option<(u8, u8, f32)>, zoom: f32, afmt: usize, sel: Option<usize>, t: f32,
    player: Option<Player>, tex: Option<egui::TextureHandle>, dirty: bool, status: String,
    ratio: usize, res: u32, fps: u32, hevc: bool, mbps: u32, mov: bool, audio_only: bool,
    settings: home::Settings, editing: bool, file: Option<std::path::PathBuf>, new_name: String, confirm: Option<std::path::PathBuf>, art_cache: std::collections::HashMap<String, home::Art>, export: Option<Child>, show_export: bool, active: usize,
}

const STICKERS: [&str; 8] = ["😀", "😂", "😍", "🔥", "⭐", "❤", "👍", "🎉"];
const TRANSITIONS: [&str; 18] = ["", "wiperight", "wipeup", "slideright", "slidedown", "smoothleft", "radial", "zoomin", "hblur", "fade", "fadeblack", "fadewhite", "wipeleft", "slideleft", "slideup", "circleopen", "dissolve", "pixelize"];
const ANIMS: [&str; 3] = ["None", "Fade in", "Slide up"];
const RATIOS: [(&str, u32, u32); 3] = [("16:9", 16, 9), ("9:16", 9, 16), ("1:1", 1, 1)];

impl App {
    fn size(&self, short: u32) -> (u32, u32) {
        let (_, a, b) = RATIOS[self.ratio];
        let even = |v: u32| v / 2 * 2;
        if a >= b { (even(short * a / b), short) } else { (short, even(short * b / a)) }
    }
    fn total(&self) -> f32 { self.clips.iter().map(Clip::len).sum() }
    fn locate(&self) -> Option<(usize, f32)> {
        let mut s = 0.0;
        for (i, c) in self.clips.iter().enumerate() {
            if self.t < s + c.len() || i + 1 == self.clips.len() { return Some((i, s)); }
            s += c.len();
        }
        None
    }
    fn state(&self) -> State { (self.clips.clone(), self.sounds.clone(), self.overs.clone()) }
    fn history(&mut self, back: bool) {
        let Some(s) = (if back { self.undo.pop() } else { self.redo.pop() }) else { return };
        let now = self.state();
        if back { self.redo.push(now) } else { self.undo.push(now) }
        (self.clips, self.sounds, self.overs) = s;
        self.sel = None; self.snd = None; self.over = None; self.player = None; self.dirty = true;
    }
    fn snapshot(&mut self) {
        self.player = None;
        self.undo.push(self.state());
        self.redo.clear();
        if self.undo.len() > 50 { self.undo.remove(0); }
        self.dirty = true;
    }
    fn decoder(&self, i: usize, offset: f32) -> Command {
        let (w, h) = self.size(360);
        let mut cmd = tool("ffmpeg");
        cmd.args(["-v", "error"]);
        let mut next = 0;
        let mut graph = video_graph(&mut cmd, &self.clips, i, &mut next, (w, h), FPS, offset);
        let t0 = self.clips[..i].iter().map(Clip::len).sum::<f32>() + offset;
        graph += &timeline::composite(&mut cmd, &self.overs, &format!("[v{i}]"), t0, &mut next, w, FPS);
        cmd.args(["-filter_complex", graph.trim_end_matches(';'), "-map", "[out]", "-an", "-pix_fmt", "rgb24", "-f", "rawvideo"]);
        cmd.stdout(Stdio::piped());
        cmd
    }
    fn set_frame(&mut self, ctx: &egui::Context, data: &[u8]) {
        let (w, h) = self.size(360);
        if data.len() == (w * h * 3) as usize {
            let img = egui::ColorImage::from_rgb([w as usize, h as usize], data);
            self.tex = Some(ctx.load_texture("frame", img, egui::TextureOptions::LINEAR));
        }
    }
    fn still(&mut self, ctx: &egui::Context) {
        let Some((i, s)) = self.locate() else { self.tex = None; return };
        let mut cmd = self.decoder(i, (self.t - s).min(self.clips[i].len() - 0.05).max(0.0));
        cmd.args(["-frames:v", "1", "-"]);
        match cmd.output() {
            Ok(o) => self.set_frame(ctx, &o.stdout),
            Err(_) => self.status = "FFmpeg not found. Install it and add it to PATH.".into(),
        }
    }
    fn play(&mut self) {
        if self.t >= self.total() - 0.1 { self.t = 0.0; }
        let Some((i, s)) = self.locate() else { return };
        let off = self.t - s;
        let mut cmd = self.decoder(i, off);
        cmd.arg("-");
        let Ok(mut video) = cmd.spawn() else { self.status = "Could not start FFmpeg".into(); return };
        let Some(mut pipe) = video.stdout.take() else { return };
        let (w, h) = self.size(360);
        let (tx, frames) = sync_channel(4);
        std::thread::spawn(move || loop {
            let mut buf = vec![0; (w * h * 3) as usize];
            if pipe.read_exact(&mut buf).is_err() || tx.send(buf).is_err() { break; }
        });
        self.player = Some(Player { video, frames, clip: i, from: self.t, clock: None, shown: 0 });
    }
    fn tick(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.player.take() else { return };
        let elapsed = p.clock.map_or(0.0, |c| c.elapsed().as_secs_f32());
        let mut latest = None;
        while p.shown <= (elapsed * FPS as f32) as u32 {
            match p.frames.try_recv() { Ok(f) => { latest = Some(f); p.shown += 1 } Err(_) => break }
        }
        if let Some(f) = latest {
            self.set_frame(ctx, &f);
            if p.clock.is_none() {
                p.clock = Some(Instant::now());
                let from = p.from;
                self.start_audio(from);
            }
        }
        if p.clock.is_some() { self.t = p.from + elapsed; }
        let end: f32 = self.clips[..=p.clip].iter().map(Clip::len).sum();
        ctx.request_repaint();
        if self.t < end { self.player = Some(p); return; }
        let last = p.clip + 1 == self.clips.len();
        drop(p);
        self.t = end + if last { 0.0 } else { 0.001 };
        if !last { self.play(); }
    }
    fn split(&mut self) {
        if self.cut_overlay(0) { return; }
        let Some((i, s)) = self.locate() else { return };
        let at = self.clips[i].start + (self.t - s) * self.clips[i].speed;
        if at - self.clips[i].start < 0.1 || self.clips[i].end - at < 0.1 { return; }
        self.snapshot();
        let mut b = self.clips[i].clone();
        b.start = at;
        b.shift((at - self.clips[i].start) / self.clips[i].speed);
        self.clips[i].end = at;
        self.clips.insert(i + 1, b);
        self.sel = Some(i + 1);
    }
    /// Q removes what is left of the playhead in the clip, W what is right. Gaps close.
    fn trim(&mut self, left: bool) {
        if self.cut_overlay(if left { 1 } else { 2 }) { return; }
        if let Some(k) = self.snd.filter(|&k| k < self.sounds.len()) {
            let cut = self.t - self.sounds[k].at;
            if cut < 0.05 || self.sounds[k].len() - cut < 0.05 { return; }
            self.snapshot();
            let a = &mut self.sounds[k];
            if left { a.start += cut; a.at = self.t; } else { a.end = a.start + cut; }
            return;
        }
        let Some((i, s)) = self.locate() else { return };
        let at = self.clips[i].start + (self.t - s) * self.clips[i].speed;
        if at - self.clips[i].start < 0.1 || self.clips[i].end - at < 0.1 { return; }
        self.snapshot();
        if left { let c = &mut self.clips[i]; c.shift((at - c.start) / c.speed); c.start = at; self.t = s; } else { self.clips[i].end = at; }
    }
    fn delete(&mut self) {
        if let Some(i) = self.sel.filter(|&i| i < self.clips.len()) { self.snapshot(); self.remove_main(i); self.sel = None; self.t = self.t.min(self.total()); }
    }
    fn import(&mut self) {
        for p in rfd::FileDialog::new().pick_files().unwrap_or_default() {
            match probe(&p.to_string_lossy()) {
                Some(c) => self.bin.push(c),
                None => self.status = format!("Cannot import {} (video and photo only for now)", p.display()),
            }
        }
    }
    fn load(&mut self, json: &str) -> bool {
        type Old = (Vec<Clip>, usize);
        let parsed = serde_json::from_str::<(Vec<Clip>, usize, Vec<audio::Sound>, Vec<timeline::Over>)>(json)
            .or_else(|_| serde_json::from_str::<(Vec<Clip>, usize, Vec<audio::Sound>)>(json).map(|(c, r, a)| (c, r, a, Vec::new())))
            .or_else(|_| serde_json::from_str::<Old>(json).map(|(c, r)| (c, r, Vec::new(), Vec::new())));
        let Ok((c, r, a, o)) = parsed else { self.status = "Not a valid project file".into(); return false };
        (self.clips, self.ratio, self.sounds, self.overs) = (c, r.min(2), a, o);
        self.bin = self.clips.iter().filter(|c| !c.path.is_empty()).cloned().collect();
        self.bin.dedup_by(|a, b| a.path == b.path);
        (self.t, self.sel, self.snd, self.over, self.tex) = (0.0, None, None, None, None);
        self.markers.clear();
        self.status.clear();
        true
    }
    fn render(&mut self) {
        if self.clips.is_empty() { self.status = "Timeline is empty".into(); return; }
        let (aext, codec) = [("m4a", "aac"), ("mp3", "libmp3lame"), ("wav", "pcm_s16le"), ("flac", "flac")][self.afmt];
        let ext = if self.audio_only { aext } else if self.mov { "mov" } else { "mp4" };
        let Some(out) = rfd::FileDialog::new().set_file_name(format!("shadow.{ext}")).save_file() else { return };
        let (w, h) = self.size(self.res);
        let mut cmd = tool("ffmpeg");
        cmd.args(["-y", "-v", "error"]);
        let (mut graph, mut joined) = (String::new(), String::new());
        let mut next = 0;
        if !self.audio_only {
            for i in 0..self.clips.len() {
                graph += &video_graph(&mut cmd, &self.clips, i, &mut next, (w, h), self.fps, 0.0);
                joined += &format!("[v{i}]");
            }
            graph += &format!("{joined}concat=n={}:v=1:a=0[base];", self.clips.len());
            graph += &timeline::composite(&mut cmd, &self.overs, "[base]", 0.0, &mut next, w, self.fps);
            graph += ";";
        }
        graph += &audio::mix(&mut cmd, &self.clips, &self.all_sounds(), &mut next, 0.0);
        cmd.args(["-filter_complex", &graph, "-map", "[a]", "-c:a", if self.audio_only { codec } else { "aac" }, "-b:a", "192k"]);
        if !self.audio_only {
            cmd.args(["-map", "[out]", "-c:v", if self.hevc { "libx265" } else { "libx264" }, "-preset", "veryfast", "-b:v", &format!("{}M", self.mbps)]);
        }
        if let Ok(log) = std::fs::File::create(log_path()) { cmd.stderr(log); }
        self.export = cmd.arg(out).spawn().ok();
        self.status = if self.export.is_some() { "Exporting..." } else { "Could not start FFmpeg" }.into();
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.tick(ctx);
        if let Some(child) = &mut self.export {
            if let Ok(Some(s)) = child.try_wait() {
                self.status = if s.success() { "Export finished".into() } else {
                    let log = std::fs::read_to_string(log_path()).unwrap_or_default();
                    format!("Export failed: {}", log.lines().last().unwrap_or("unknown error"))
                };
                self.export = None;
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        if !self.editing { self.player = None; self.live = None; self.home(ctx); return; }
        if !ctx.wants_keyboard_input() {
            let (space, split, q, w, del, undo) = ctx.input(|i| (i.key_pressed(Key::Space), i.modifiers.command && i.key_pressed(Key::B),
                i.key_pressed(Key::Q), i.key_pressed(Key::W), i.key_pressed(Key::Delete), i.modifiers.command && i.key_pressed(Key::Z)));
            if space { if self.player.take().is_none() { self.play() } }
            let snd = self.snd.filter(|&k| k < self.sounds.len());
            if split { match snd { Some(k) => self.split_sound(k), None => self.split() } }
            if q { self.trim(true) }
            if w { self.trim(false) }
            if del { self.delete_selected() }
            if undo { self.history(true) }
            let (redo, p, n, m, home, end, l, r) = ctx.input(|i| (i.modifiers.command && i.key_pressed(Key::Y), i.key_pressed(Key::P), i.key_pressed(Key::N), i.key_pressed(Key::M),
                i.key_pressed(Key::Home), i.key_pressed(Key::End), i.key_pressed(Key::ArrowLeft), i.key_pressed(Key::ArrowRight)));
            if redo { self.history(false) }
            if p { self.magnet = !self.magnet; if self.magnet { self.snapshot(); self.clips.retain(|c| !c.path.is_empty()); } }
            if n { self.snap = !self.snap }
            if m { self.marker() }
            if home || end || l || r {
                self.player = None; self.dirty = true;
                self.t = if home { 0.0 } else if end { self.total() } else { (self.t + if r { 1.0 } else { -1.0 } / self.fps as f32).clamp(0.0, self.total()) };
            }
        }
        egui::TopBottomPanel::top("top").show(ctx, |ui| ui.horizontal(|ui| {
            ui.heading("Shadow Editor 0.6");
            if ui.button("< Home").clicked() { self.save(); self.editing = false; self.status.clear(); }
            if ui.button("Save").clicked() { self.save() }
            if ui.button("Export").clicked() { self.show_export = true }
            ui.label(&self.status);
        }));
        egui::TopBottomPanel::bottom("timeline").min_height(170.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Split (Ctrl+B)").clicked() { match self.snd.filter(|&k| k < self.sounds.len()) { Some(k) => self.split_sound(k), None => self.split() } }
                if ui.button("Undo").clicked() { self.history(true) }
                if ui.button("Redo").clicked() { self.history(false) }
                if ui.toggle_value(&mut self.magnet, "Magnet (P)").changed() && self.magnet { self.snapshot(); self.clips.retain(|c| !c.path.is_empty()); }
                ui.toggle_value(&mut self.snap, "Snap (N)");
                if ui.button("Marker (M)").clicked() { self.marker() }
                if ui.button("Extract audio").clicked() { self.extract_audio() }
                ui.add(egui::Slider::new(&mut self.zoom, 0.5..=200.0).logarithmic(true).text("Zoom"));
                if ui.button("Delete left (Q)").clicked() { self.trim(true) }
                if ui.button("Delete right (W)").clicked() { self.trim(false) }
                if ui.button("Delete").clicked() { self.delete_selected() }
                if ui.button("Duplicate").clicked() {
                    if self.cut_overlay(3) {} else if let Some(k) = self.snd.filter(|&k| k < self.sounds.len()) {
                        self.snapshot();
                        let mut a = self.sounds[k].clone();
                        a.at += a.len();
                        self.sounds.push(a);
                        self.snd = Some(self.sounds.len() - 1);
                    } else if let Some(i) = self.sel.filter(|&i| i < self.clips.len()) { self.snapshot(); let c = self.clips[i].clone(); self.clips.insert(i + 1, c); }
                }
            });
            self.timeline(ui);
        });
        egui::SidePanel::left("media").default_width(200.0).show(ctx, |ui| {
            ui.heading("Media");
            if ui.button("Import").clicked() { self.import() }
            let mut add = None;
            egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| for c in self.bin.clone() {
                if let Some(t) = self.thumb(ui.ctx(), &c.path) { ui.image(&t); }
                ui.horizontal(|ui| {
                    if ui.button(format!("+ {}", c.name())).clicked() { add = Some((c.clone(), false)) }
                    if ui.button("Overlay").clicked() { add = Some((c.clone(), true)) }
                });
            });
            match add { Some((c, true)) => self.add_overlay(c), Some((c, false)) => { self.snapshot(); self.clips.push(c); } None => {} }
            self.audio_panel(ui);
        });
        egui::SidePanel::right("inspector").default_width(260.0).show(ctx, |ui| { egui::ScrollArea::vertical().show(ui, |ui| {
            if let Some(k) = self.over.filter(|&k| k < self.overs.len()) { self.overlay_panel(ui, k); return; }
            if let Some(k) = self.snd.filter(|&k| k < self.sounds.len()) { self.sound_panel(ui, k); return; }
            let Some(i) = self.sel.filter(|&i| i < self.clips.len()) else {
                ui.heading("Project");
                for (n, r) in RATIOS.iter().enumerate() {
                    if ui.radio_value(&mut self.ratio, n, r.0).changed() { self.player = None; self.dirty = true; }
                }
                return;
            };
            ui.heading("Clip");
            let before = self.clips[i].clone();
            let c = &mut self.clips[i];
            let mut changed = false;
            let mut started = false;
            let max = c.source_len;
            for (value, range, label) in [
                (&mut c.start, 0.0..=max - 0.1, "Trim start"), (&mut c.end, 0.1..=max, "Trim end"),
                (&mut c.speed, 0.5..=4.0, "Speed"), (&mut c.volume, 0.0..=2.0, "Volume"),
                (&mut c.scale, 0.2..=3.0, "Scale"), (&mut c.opacity, 0.0..=1.0, "Opacity"),
                (&mut c.brightness, -0.5..=0.5, "Brightness"), (&mut c.contrast, 0.0..=2.0, "Contrast"),
                (&mut c.saturation, 0.0..=3.0, "Saturation"), (&mut c.fade, 0.0..=3.0, "Fade"),
            ] {
                let r = ui.add(egui::Slider::new(value, range).text(label));
                changed |= r.changed();
                started |= r.drag_started();
            }
            c.end = c.end.max(c.start + 0.1);
            let mut edited = false;
            let mut ramp = None;
            let mut local = self.clips[i].clone();
            let c = &mut local;
            let mut track = |r: egui::Response| { changed |= r.changed(); started |= r.drag_started(); };
            ui.separator();
            ui.horizontal(|ui| {
                for (name, sticker) in [("+ Title", false), ("+ Sticker", true)] {
                    if ui.button(name).clicked() {
                        c.labels.push(if sticker { Label { text: "🔥".into(), y: 0.3, size: 0.2, color: [255, 210, 60], sticker, ..Label::default() } }
                            else { Label { text: "Your title".into(), ..Label::default() } });
                        self.active = c.labels.len() - 1;
                        edited = true;
                    }
                }
            });
            for (n, l) in c.labels.iter().enumerate() {
                ui.radio_value(&mut self.active, n, format!("{}: {}", if l.sticker { "Sticker" } else { "Title" }, l.text));
            }
            let len = c.len();
            let mut remove = false;
            if let Some(label) = c.labels.get_mut(self.active) {
                ui.label("Drag on the preview to move it");
                track(ui.text_edit_singleline(&mut label.text));
                if label.sticker {
                    ui.horizontal_wrapped(|ui| {
                        for e in STICKERS { track(ui.selectable_value(&mut label.text, e.to_string(), egui::RichText::new(e).size(28.0))); }
                    });
                }
                track(ui.color_edit_button_srgb(&mut label.color));
                for (v, range, name) in [(&mut label.size, 0.03..=0.5, "Size"), (&mut label.from, 0.0..=len, "Show at (s)"), (&mut label.to, 0.0..=len, "Hide at (0 = end)")] {
                    track(ui.add(egui::Slider::new(v, range).text(name)));
                }
                ui.horizontal(|ui| {
                    for (n, name) in ANIMS.iter().enumerate() { track(ui.selectable_value(&mut label.anim, n as u8, *name)); }
                });
                if !label.sticker { track(ui.checkbox(&mut label.boxed, "Background box")); }
                remove = ui.button("Remove").clicked();
            }
            if remove { c.labels.remove(self.active); self.active = 0; edited = true; }
            if i > 0 {
                ui.separator();
                ui.strong("Transition from previous clip");
                ui.horizontal_wrapped(|ui| {
                    for t in TRANSITIONS { if self.transition_tile(ui, t, c.transition == t).clicked() { c.transition = t.to_string(); edited = true; } }
                });
                track(ui.add(egui::Slider::new(&mut c.trans_len, 0.2..=2.0).text("Seconds")));
            }
            self.clips[i] = local;
            changed |= edited;
            ui.separator();
            ui.strong("Speed curve presets");
            ui.horizontal_wrapped(|ui| for (name, s) in [("Ramp up", [0.5, 0.7, 1.0, 1.5, 2.0, 3.0]), ("Ramp down", [3.0, 2.0, 1.5, 1.0, 0.7, 0.5]), ("Hero", [3.0, 2.0, 0.5, 0.5, 2.0, 3.0]), ("Bullet", [1.0, 3.0, 0.5, 0.5, 3.0, 1.0])] {
                if ui.button(name).clicked() { ramp = Some(s); }
            });
            if started || (changed && !ctx.input(|i| i.pointer.any_down())) {
                let mut old = self.state();
                old.0[i] = before;
                self.undo.push(old);
            }
            if changed { self.player = None; self.dirty = true; }
            if let Some(s) = ramp { self.ramp(i, s); self.player = None; }
        }); });
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button(if self.player.is_some() { "Pause" } else { "Play" }).clicked() {
                    if self.player.take().is_none() { self.play() }
                }
                ui.monospace(format!("{:.2} / {:.2} s", self.t, self.total()));
            });
            if let Some(tex) = &self.tex {
                let s = tex.size_vec2();
                let k = (ui.available_width() / s.x).min(ui.available_height() / s.y);
                let r = ui.add(egui::Image::new(tex).fit_to_exact_size(s * k).sense(Sense::drag()));
                let picked = self.sel.filter(|&i| i < self.clips.len() && self.active < self.clips[i].labels.len());
                if let Some(k) = self.over.filter(|&k| k < self.overs.len()) {
                    if r.drag_started() { self.snapshot(); }
                    if r.dragged() {
                        let d = r.drag_delta() / r.rect.size();
                        self.overs[k].x += d.x; self.overs[k].y += d.y;
                        self.dirty = true;
                    }
                } else if let Some(i) = picked {
                    if r.drag_started() { self.snapshot(); }
                    let l = &mut self.clips[i].labels[self.active];
                    if r.dragged() {
                        let d = r.drag_delta() / r.rect.size();
                        l.x = (l.x + d.x).clamp(0.0, 1.0);
                        l.y = (l.y + d.y).clamp(0.0, 1.0);
                        self.dirty = true;
                    }
                    let at = r.rect.min + r.rect.size() * vec2(l.x, l.y);
                    ui.painter().circle_stroke(at, 8.0, (2.0, Color32::YELLOW));
                }
            }
        });
        let mut open = self.show_export;
        egui::Window::new("Export").open(&mut open).show(ctx, |ui| {
            ui.checkbox(&mut self.audio_only, "Audio only");
            if self.audio_only { ui.horizontal(|ui| for (n, f) in ["AAC", "MP3", "WAV", "FLAC"].iter().enumerate() { ui.selectable_value(&mut self.afmt, n, *f); }); }
            ui.add_enabled_ui(!self.audio_only, |ui| {
                egui::ComboBox::from_label("Resolution").selected_text(format!("{}p", self.res)).show_ui(ui, |ui| {
                    for r in [480, 720, 1080, 1440, 2160] { ui.selectable_value(&mut self.res, r, format!("{r}p")); }
                });
                ui.add(egui::Slider::new(&mut self.fps, 24..=60).text("fps"));
                ui.add(egui::Slider::new(&mut self.mbps, 1..=50).text("Mbps"));
                ui.checkbox(&mut self.hevc, "H.265 (much slower)");
                ui.checkbox(&mut self.mov, "MOV container");
            });
            ui.label(format!("{:.1} s, about {:.0} MB", self.total(), self.total() * if self.audio_only { 0.192 } else { self.mbps as f32 + 0.192 } / 8.0));
            if ui.add_enabled(self.export.is_none(), egui::Button::new("Export")).clicked() { self.render() }
        });
        self.show_export = open;
        if self.player.is_none() { self.live = None; }
        if self.recording.is_some() { ctx.request_repaint(); }
        if self.dirty && self.player.is_none() && !ctx.input(|i| i.pointer.any_down()) {
            self.dirty = false;
            self.still(ctx);
            ctx.request_repaint();
        }
    }
}

fn main() -> eframe::Result<()> {
    let fonts = egui::FontDefinitions::default().font_data;
    for (name, file) in [("Ubuntu-Light", "ui.ttf"), ("NotoEmoji-Regular", "emoji.ttf")] {
        if let Some(f) = fonts.get(name) { let _ = std::fs::write(work_dir().join(file), &f.font); }
    }
    let settings = home::load_settings();
    let options = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_inner_size([1200.0, 700.0]), ..Default::default() };
    eframe::run_native("Shadow Editor", options, Box::new(move |cc| {
        let app = App { res: settings.res, fps: settings.fps, mbps: 6, magnet: true, snap: true, zoom: 30.0, settings, ..Default::default() };
        app.theme(&cc.egui_ctx);
        Box::new(app)
    }))
}

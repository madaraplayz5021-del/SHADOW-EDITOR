#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod media;
use eframe::egui::{self, pos2, vec2, Color32, Key, Rect, Sense};
use media::{probe, tool, video_graph, work_dir, Clip, Label};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver};
use std::time::Instant;

const FPS: u32 = 24;
fn log_path() -> std::path::PathBuf { std::env::temp_dir().join("shadow-editor-export.log") }

struct Player { video: Child, audio: Option<Child>, frames: Receiver<Vec<u8>>, clip: usize, from: f32, clock: Option<Instant>, shown: u32 }
impl Drop for Player {
    fn drop(&mut self) {
        for c in std::iter::once(&mut self.video).chain(self.audio.as_mut()) { let _ = c.kill(); let _ = c.wait(); }
    }
}

#[derive(Default)]
struct App {
    bin: Vec<Clip>, clips: Vec<Clip>, undo: Vec<Vec<Clip>>, sel: Option<usize>, t: f32,
    player: Option<Player>, tex: Option<egui::TextureHandle>, dirty: bool, status: String,
    ratio: usize, res: u32, fps: u32, hevc: bool, mbps: u32, mov: bool, audio_only: bool,
    export: Option<Child>, show_export: bool, active: usize,
}

const STICKERS: [&str; 8] = ["😀", "😂", "😍", "🔥", "⭐", "❤", "👍", "🎉"];
const TRANSITIONS: [&str; 10] = ["", "fade", "fadeblack", "fadewhite", "wipeleft", "slideleft", "slideup", "circleopen", "dissolve", "pixelize"];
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
    fn snapshot(&mut self) {
        self.player = None;
        self.undo.push(self.clips.clone());
        if self.undo.len() > 50 { self.undo.remove(0); }
        self.dirty = true;
    }
    fn decoder(&self, i: usize, offset: f32) -> Command {
        let (w, h) = self.size(360);
        let mut cmd = tool("ffmpeg");
        cmd.args(["-v", "error"]);
        let graph = video_graph(&mut cmd, &self.clips, i, &mut 0, (w, h), FPS, offset);
        cmd.args(["-filter_complex", graph.trim_end_matches(';'), "-map", &format!("[v{i}]"), "-an", "-pix_fmt", "rgb24", "-f", "rawvideo"]);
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
        self.player = Some(Player { video, audio: None, frames, clip: i, from: self.t, clock: None, shown: 0 });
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
                let c = &self.clips[p.clip];
                let start: f32 = self.clips[..p.clip].iter().map(Clip::len).sum();
                if c.has_audio && !c.image {
                    p.audio = tool("ffplay")
                        .args(["-v", "quiet", "-nodisp", "-autoexit", "-ss", &(c.start + (p.from - start) * c.speed).to_string(),
                               "-t", &(c.end - c.start).to_string(), "-af", &format!("atempo={},volume={}", c.speed, c.volume), &c.path])
                        .spawn().ok();
                }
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
        let Some((i, s)) = self.locate() else { return };
        let at = self.clips[i].start + (self.t - s) * self.clips[i].speed;
        if at - self.clips[i].start < 0.1 || self.clips[i].end - at < 0.1 { return; }
        self.snapshot();
        if left { let c = &mut self.clips[i]; c.shift((at - c.start) / c.speed); c.start = at; self.t = s; } else { self.clips[i].end = at; }
    }
    fn delete(&mut self) {
        if let Some(i) = self.sel.filter(|&i| i < self.clips.len()) { self.snapshot(); self.clips.remove(i); self.sel = None; self.t = self.t.min(self.total()); }
    }
    fn import(&mut self) {
        for p in rfd::FileDialog::new().pick_files().unwrap_or_default() {
            match probe(&p.to_string_lossy()) {
                Some(c) => self.bin.push(c),
                None => self.status = format!("Cannot import {} (video and photo only for now)", p.display()),
            }
        }
    }
    fn project(&mut self, save: bool) {
        let dialog = rfd::FileDialog::new().add_filter("Shadow project", &["shadow"]);
        if save {
            if let Some(p) = dialog.save_file() {
                let ok = serde_json::to_string(&(&self.clips, self.ratio)).ok().and_then(|j| std::fs::write(p, j).ok()).is_some();
                self.status = if ok { "Project saved" } else { "Could not save" }.into();
            }
        } else if let Some(p) = dialog.pick_file() {
            match std::fs::read_to_string(p).ok().and_then(|j| serde_json::from_str::<(Vec<Clip>, usize)>(&j).ok()) {
                Some((c, r)) => { self.snapshot(); self.clips = c; self.ratio = r.min(2); self.t = 0.0; self.sel = None; }
                None => self.status = "Not a valid project file".into(),
            }
        }
    }
    fn render(&mut self) {
        if self.clips.is_empty() { self.status = "Timeline is empty".into(); return; }
        let ext = if self.audio_only { "m4a" } else if self.mov { "mov" } else { "mp4" };
        let Some(out) = rfd::FileDialog::new().set_file_name(format!("shadow.{ext}")).save_file() else { return };
        let (w, h) = self.size(self.res);
        let mut cmd = tool("ffmpeg");
        cmd.args(["-y", "-v", "error"]);
        let (mut graph, mut joined) = (String::new(), String::new());
        let mut next = 0;
        for (i, c) in self.clips.iter().enumerate() {
            let main = next;
            if self.audio_only {
                c.input(&mut cmd, 0.0);
                next += 1;
            } else {
                graph += &video_graph(&mut cmd, &self.clips, i, &mut next, (w, h), self.fps, 0.0);
                joined += &format!("[v{i}]");
            }
            if c.has_audio && !c.image {
                graph += &format!("[{main}:a]asetpts=PTS-STARTPTS,atempo={},volume={},aresample=48000,aformat=channel_layouts=stereo,apad,atrim=duration={}[a{i}];", c.speed, c.volume, c.len());
            } else {
                graph += &format!("anullsrc=r=48000:cl=stereo,atrim=duration={}[a{i}];", c.len());
            }
            joined += &format!("[a{i}]");
        }
        let v = u8::from(!self.audio_only);
        graph += &format!("{joined}concat=n={}:v={v}:a=1{}[a]", self.clips.len(), if v == 1 { "[v]" } else { "" });
        cmd.args(["-filter_complex", &graph, "-map", "[a]", "-c:a", "aac", "-b:a", "192k"]);
        if !self.audio_only {
            cmd.args(["-map", "[v]", "-c:v", if self.hevc { "libx265" } else { "libx264" }, "-preset", "veryfast", "-b:v", &format!("{}M", self.mbps)]);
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
        if !ctx.wants_keyboard_input() {
            let (space, split, q, w, del, undo) = ctx.input(|i| (i.key_pressed(Key::Space), i.modifiers.command && i.key_pressed(Key::B),
                i.key_pressed(Key::Q), i.key_pressed(Key::W), i.key_pressed(Key::Delete), i.modifiers.command && i.key_pressed(Key::Z)));
            if space { if self.player.take().is_none() { self.play() } }
            if split { self.split() }
            if q { self.trim(true) }
            if w { self.trim(false) }
            if del { self.delete() }
            if undo { if let Some(u) = self.undo.pop() { self.player = None; self.clips = u; self.sel = None; self.dirty = true; } }
        }
        egui::TopBottomPanel::top("top").show(ctx, |ui| ui.horizontal(|ui| {
            ui.heading("Shadow Editor 0.3");
            if ui.button("Open project").clicked() { self.project(false) }
            if ui.button("Save project").clicked() { self.project(true) }
            if ui.button("Export").clicked() { self.show_export = true }
            ui.label(&self.status);
        }));
        egui::TopBottomPanel::bottom("timeline").min_height(170.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Split (Ctrl+B)").clicked() { self.split() }
                if ui.button("Delete left (Q)").clicked() { self.trim(true) }
                if ui.button("Delete right (W)").clicked() { self.trim(false) }
                if ui.button("Delete").clicked() { self.delete() }
                if ui.button("Duplicate").clicked() {
                    if let Some(i) = self.sel.filter(|&i| i < self.clips.len()) { self.snapshot(); let c = self.clips[i].clone(); self.clips.insert(i + 1, c); }
                }
            });
            egui::ScrollArea::horizontal().show(ui, |ui| {
                let px = 30.0;
                let width = (self.total() * px).max(ui.available_width());
                let (res, paint) = ui.allocate_painter(vec2(width, 90.0), Sense::click_and_drag());
                let (left, top) = (res.rect.left(), res.rect.top());
                let mut x = left;
                for (i, c) in self.clips.iter().enumerate() {
                    let r = Rect::from_min_size(pos2(x, top + 20.0), vec2(c.len() * px - 2.0, 60.0));
                    let on = self.sel == Some(i);
                    paint.rect_filled(r, 4.0, if on { Color32::from_rgb(130, 100, 220) } else { Color32::from_rgb(70, 60, 110) });
                    paint.with_clip_rect(r).text(r.left_top() + vec2(5.0, 5.0), egui::Align2::LEFT_TOP, format!("{}{}", if c.transition.is_empty() { "" } else { "◆ " }, c.name()), egui::FontId::proportional(12.0), Color32::WHITE);
                    x += c.len() * px;
                }
                paint.vline(left + self.t * px, res.rect.y_range(), (2.0, Color32::WHITE));
                if let Some(p) = res.interact_pointer_pos() {
                    self.player = None;
                    self.t = ((p.x - left) / px).clamp(0.0, self.total());
                    self.sel = self.locate().map(|l| l.0);
                    self.dirty = true;
                }
            });
        });
        egui::SidePanel::left("media").default_width(200.0).show(ctx, |ui| {
            ui.heading("Media");
            if ui.button("Import").clicked() { self.import() }
            let mut add = None;
            egui::ScrollArea::vertical().show(ui, |ui| for c in &self.bin {
                if ui.button(format!("+ {}", c.name())).clicked() { add = Some(c.clone()) }
            });
            if let Some(c) = add { self.snapshot(); self.clips.push(c); }
        });
        egui::SidePanel::right("inspector").default_width(260.0).show(ctx, |ui| { egui::ScrollArea::vertical().show(ui, |ui| {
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
                        for e in STICKERS { track(ui.selectable_value(&mut label.text, e.to_string(), e)); }
                    });
                }
                track(ui.color_edit_button_srgb(&mut label.color));
                for (v, range, name) in [(&mut label.size, 0.03..=0.5, "Size"), (&mut label.from, 0.0..=len, "Show at (s)"), (&mut label.to, 0.0..=len, "Hide at (0 = end)")] {
                    track(ui.add(egui::Slider::new(v, range).text(name)));
                }
                ui.horizontal(|ui| {
                    for (n, name) in ANIMS.iter().enumerate() { track(ui.selectable_value(&mut label.anim, n as u8, *name)); }
                });
                remove = ui.button("Remove").clicked();
            }
            if remove { c.labels.remove(self.active); self.active = 0; edited = true; }
            if i > 0 {
                ui.separator();
                ui.strong("Transition from previous clip");
                ui.horizontal_wrapped(|ui| {
                    for t in TRANSITIONS { track(ui.selectable_value(&mut c.transition, t.to_string(), if t.is_empty() { "none" } else { t })); }
                });
                track(ui.add(egui::Slider::new(&mut c.trans_len, 0.2..=2.0).text("Seconds")));
            }
            changed |= edited;
            if started || (changed && !ctx.input(|i| i.pointer.any_down())) {
                let mut old = self.clips.clone();
                old[i] = before;
                self.undo.push(old);
            }
            if changed { self.player = None; self.dirty = true; }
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
                if let Some(i) = picked {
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
            ui.checkbox(&mut self.audio_only, "Audio only (AAC)");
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
    let options = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_inner_size([1200.0, 700.0]), ..Default::default() };
    eframe::run_native("Shadow Editor", options, Box::new(|_| Box::new(App { res: 720, fps: 30, mbps: 6, ..Default::default() })))
}

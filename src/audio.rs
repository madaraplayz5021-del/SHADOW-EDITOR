use crate::{tool, work_dir, App, Clip};
use eframe::egui::{self, pos2, vec2, Color32, Rect, Sense};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Sound {
    pub path: String, pub at: f32, pub start: f32, pub end: f32, pub source_len: f32, pub lane: usize,
    pub volume: f32, pub fade_in: f32, pub fade_out: f32,
    pub duck: bool, pub voice: bool, pub denoise: bool, pub normalize: bool,
}
impl Sound { pub fn len(&self) -> f32 { self.end - self.start } }

/// Preview process pair: ffmpeg mixes, ffplay plays.
pub struct Live(Child, Child);
impl Drop for Live { fn drop(&mut self) { for c in [&mut self.0, &mut self.1] { let _ = c.kill(); let _ = c.wait(); } } }
pub type Peaks = Arc<Mutex<Vec<f32>>>;

const FMT: &str = "aresample=48000,aformat=channel_layouts=stereo";

/// The whole soundtrack from `from` seconds, ending in [a]. Preview and export share it.
pub fn mix(cmd: &mut Command, clips: &[Clip], sounds: &[Sound], next: &mut usize, from: f32) -> String {
    let total: f32 = clips.iter().map(Clip::len).sum();
    let (mut g, mut joined, mut n, mut t) = (String::new(), String::new(), 0, 0.0);
    for c in clips {
        let (off, len) = ((from - t).max(0.0), c.len());
        t += len;
        let left = len - off;
        if left < 0.02 { continue; }
        if c.has_audio && !c.image {
            cmd.args(["-ss", &(c.start + off * c.speed).to_string(), "-t", &(left * c.speed).to_string(), "-vn", "-i", &c.path]);
            g += &format!("[{next}:a]asetpts=PTS-STARTPTS,atempo={},volume={},{FMT},apad,atrim=duration={left}[c{n}];", c.speed, c.volume);
            *next += 1;
        } else {
            g += &format!("anullsrc=r=48000:cl=stereo,atrim=duration={left}[c{n}];");
        }
        joined += &format!("[c{n}]");
        n += 1;
    }
    g += &format!("{joined}concat=n={n}:v=0:a=1[main];");
    let live: Vec<&Sound> = sounds.iter().filter(|s| s.at + s.len() > from && s.at < total).collect();
    for (k, s) in live.iter().enumerate() {
        let skip = (from - s.at).max(0.0);
        cmd.args(["-ss", &(s.start + skip).to_string(), "-t", &(s.len() - skip).to_string(), "-vn", "-i", &s.path]);
        let mut f = format!("asetpts=PTS-STARTPTS+{skip}/TB");
        if s.denoise { f += ",afftdn=nf=-25"; }
        if s.normalize { f += ",loudnorm=I=-16:TP=-1.5"; }
        f += &format!(",volume={}", s.volume);
        if s.fade_in > 0.0 { f += &format!(",afade=t=in:st=0:d={}", s.fade_in); }
        if s.fade_out > 0.0 { f += &format!(",afade=t=out:st={}:d={}", (s.len() - s.fade_out).max(0.0), s.fade_out); }
        g += &format!("[{next}:a]{f},asetpts=PTS-STARTPTS,{FMT},adelay={}:all=1[s{k}];", ((s.at - from).max(0.0) * 1000.0) as u64);
        *next += 1;
    }
    // Speech (video sound and voiceovers) drives the ducking of music.
    let ducked: Vec<usize> = (0..live.len()).filter(|&k| live[k].duck && !live[k].voice).collect();
    let voices: Vec<usize> = (0..live.len()).filter(|&k| live[k].voice).collect();
    let mut inputs: Vec<String> = vec!["[main]".into()];
    inputs.extend((0..live.len()).map(|k| format!("[s{k}]")));
    if !ducked.is_empty() {
        g += "[main]asplit[m0][key0];";
        inputs[0] = "[m0]".into();
        let mut key = "[key0]".to_string();
        for &k in &voices {
            g += &format!("[s{k}]asplit[s{k}m][s{k}k];");
            inputs[k + 1] = format!("[s{k}m]");
            key += &format!("[s{k}k]");
        }
        g += &format!("{key}amix=inputs={}:duration=longest:normalize=0,apad,asplit={}", voices.len() + 1, ducked.len());
        for k in &ducked { g += &format!("[k{k}]"); }
        g += ";";
        for &k in &ducked {
            g += &format!("[s{k}][k{k}]sidechaincompress=threshold=0.03:ratio=8:attack=20:release=400[d{k}];");
            inputs[k + 1] = format!("[d{k}]");
        }
    }
    g + &format!("{}amix=inputs={}:duration=longest:normalize=0,alimiter=limit=0.95,apad,atrim=duration={}[a]", inputs.concat(), inputs.len(), (total - from).max(0.05))
}

fn duration(path: &str) -> Option<f32> {
    let o = tool("ffprobe").args(["-v", "error", "-select_streams", "a", "-show_entries", "stream=codec_type:format=duration", "-of", "default=nw=1", path]).output().ok()?;
    let t = String::from_utf8_lossy(&o.stdout);
    if !t.contains("codec_type=audio") { return None; }
    t.lines().find_map(|l| l.strip_prefix("duration="))?.trim().parse().ok()
}

fn library() -> std::path::PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map_or_else(work_dir, Into::into);
    let d = home.join("Shadow Editor Audio");
    let _ = std::fs::create_dir_all(&d);
    d
}

const SFX: [(&str, &str); 5] = [
    ("Whoosh", "anoisesrc=d=0.8:c=pink,highpass=f=400,afade=t=in:d=0.4,afade=t=out:st=0.4:d=0.4"),
    ("Pop", "sine=f=600:d=0.12,afade=t=out:st=0.02:d=0.1"),
    ("Beep", "sine=f=1000:d=0.3"),
    ("Impact", "sine=f=60:d=1,volume=6,afade=t=out:d=1"),
    ("Riser", "aevalsrc='0.4*sin(2*PI*(200+300*t)*t)':d=2,afade=t=in:d=1.8"),
];

fn microphone() -> Option<Vec<String>> {
    let a = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect());
    if cfg!(windows) {
        let o = tool("ffmpeg").args(["-hide_banner", "-list_devices", "true", "-f", "dshow", "-i", "dummy"]).output().ok()?;
        let text = String::from_utf8_lossy(&o.stderr).into_owned();
        let name = text.lines().filter(|l| l.contains("(audio)")).find_map(|l| l.split('"').nth(1))?;
        a(&["-f", "dshow", "-i", &format!("audio={name}")])
    } else if cfg!(target_os = "macos") { a(&["-f", "avfoundation", "-i", ":0"]) } else { a(&["-f", "pulse", "-i", "default"]) }
}

impl App {
    pub fn start_audio(&mut self, from: f32) {
        if self.live.is_some() || self.clips.is_empty() { return; }
        let mut cmd = tool("ffmpeg");
        cmd.args(["-v", "error"]);
        let graph = mix(&mut cmd, &self.clips, &self.sounds, &mut 0, from);
        cmd.args(["-filter_complex", &graph, "-map", "[a]", "-f", "wav", "-"]).stdout(Stdio::piped());
        let Ok(mut source) = cmd.spawn() else { return };
        let Some(out) = source.stdout.take() else { return };
        match tool("ffplay").args(["-v", "quiet", "-nodisp", "-autoexit", "-i", "-"]).stdin(out).spawn() {
            Ok(player) => self.live = Some(Live(source, player)),
            Err(_) => { let _ = source.kill(); self.status = "ffplay not found".into(); }
        }
    }

    fn add_sound(&mut self, path: String, voice: bool, at: f32) {
        let Some(len) = duration(&path) else { self.status = format!("No audio in {path}"); return };
        self.snapshot();
        let free = |lane: usize| !self.sounds.iter().any(|s| s.lane == lane && at < s.at + s.len() && at + len > s.at);
        let lane = (0..).find(|&l| free(l)).unwrap_or(0);
        self.sounds.push(Sound { path, at, end: len, source_len: len, lane, volume: 1.0, voice, ..Sound::default() });
        self.snd = Some(self.sounds.len() - 1);
    }

    pub fn audio_panel(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.strong("Audio");
        if ui.button("Add music / sound").clicked() {
            for p in rfd::FileDialog::new().add_filter("Audio or video", &["mp3", "wav", "m4a", "aac", "flac", "ogg", "mp4", "mkv", "mov"]).pick_files().unwrap_or_default() {
                self.add_sound(p.to_string_lossy().into_owned(), false, self.t);
            }
        }
        if let Some((mut child, path, at)) = self.recording.take() {
            if ui.button("Stop recording").clicked() {
                if let Some(mut i) = child.stdin.take() { let _ = i.write_all(b"q"); }
                let _ = child.wait();
                self.player = None;
                self.add_sound(path, true, at);
            } else {
                ui.colored_label(Color32::RED, "Recording");
                self.recording = Some((child, path, at));
            }
        } else if ui.button("Record voiceover").clicked() {
            let stamp = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs());
            let path = library().join(format!("voice-{stamp}.wav"));
            let child = microphone().and_then(|mic| tool("ffmpeg").args(["-v", "error", "-y"]).args(mic).arg(&path).stdin(Stdio::piped()).spawn().ok());
            match child {
                Some(c) => {
                    self.recording = Some((c, path.to_string_lossy().into_owned(), self.t));
                    self.status = "Recording. Use headphones so playback is not picked up.".into();
                    if self.player.is_none() { self.play(); }
                }
                None => self.status = "No microphone found".into(),
            }
        }
        ui.label("Sound effects");
        ui.horizontal_wrapped(|ui| {
            for (name, src) in SFX {
                if ui.button(name).clicked() {
                    let path = library().join(format!("{name}.wav"));
                    let _ = tool("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", src]).arg(&path).status();
                    self.add_sound(path.to_string_lossy().into_owned(), false, self.t);
                }
            }
        });
    }

    pub fn extract_audio(&mut self) {
        let Some(i) = self.sel.filter(|&i| i < self.clips.len()) else { return };
        let c = self.clips[i].clone();
        if !c.has_audio || c.image { self.status = "This clip has no sound".into(); return; }
        if (c.speed - 1.0).abs() > 0.01 { self.status = "Set speed to 1.0 before extracting".into(); return; }
        let at = self.clips[..i].iter().map(Clip::len).sum();
        let count = self.sounds.len();
        self.add_sound(c.path.clone(), true, at);
        if self.sounds.len() > count {
            if let Some(s) = self.sounds.last_mut() { s.start = c.start; s.end = c.end; s.volume = c.volume; }
            self.clips[i].volume = 0.0;
        }
    }

    pub fn split_sound(&mut self, k: usize) {
        let s = self.sounds[k].clone();
        let cut = self.t - s.at;
        if cut < 0.05 || s.len() - cut < 0.05 { return; }
        self.snapshot();
        self.sounds[k].end = s.start + cut;
        self.sounds[k].fade_out = 0.0;
        self.sounds.push(Sound { at: self.t, start: s.start + cut, fade_in: 0.0, ..s });
    }

    pub fn sound_panel(&mut self, ui: &mut egui::Ui, k: usize) {
        let before = self.sounds[k].clone();
        let s = &mut self.sounds[k];
        ui.heading("Audio");
        ui.label(std::path::Path::new(&s.path).file_name().unwrap_or_default().to_string_lossy());
        let mut r = vec![
            ui.add(egui::Slider::new(&mut s.volume, 0.0..=3.0).text("Volume")),
            ui.add(egui::Slider::new(&mut s.fade_in, 0.0..=10.0).text("Fade in")),
            ui.add(egui::Slider::new(&mut s.fade_out, 0.0..=10.0).text("Fade out")),
            ui.checkbox(&mut s.duck, "Duck under speech"),
            ui.checkbox(&mut s.voice, "This is speech"),
            ui.checkbox(&mut s.denoise, "Noise reduction"),
            ui.checkbox(&mut s.normalize, "Normalize loudness"),
        ];
        let changed = r.iter().any(|r| r.changed());
        if r.drain(..).any(|r| r.drag_started() || r.clicked()) {
            let mut old = (self.clips.clone(), self.sounds.clone());
            old.1[k] = before;
            self.undo.push(old);
        }
        if changed { self.player = None; }
    }

    fn peaks(&mut self, path: &str) -> Peaks {
        self.waves.entry(path.to_string()).or_insert_with(|| {
            let out = Peaks::default();
            let (share, path) = (out.clone(), path.to_string());
            std::thread::spawn(move || {
                let child = tool("ffmpeg").args(["-v", "quiet", "-i", &path, "-vn", "-ac", "1", "-ar", "4000", "-f", "s16le", "-"]).stdout(Stdio::piped()).spawn();
                let Ok(mut child) = child else { return };
                let Some(mut pipe) = child.stdout.take() else { return };
                let mut buf = [0u8; 8000];
                while pipe.read_exact(&mut buf).is_ok() {
                    let new = buf.chunks(80).map(|c| c.chunks(2).map(|b| (i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).abs()).fold(0.0, f32::max));
                    if let Ok(mut v) = share.lock() { v.extend(new); }
                }
                let _ = child.wait();
            });
            out
        }).clone()
    }

    /// Draws only the visible columns, so long files stay fast.
    fn wave(&mut self, p: &egui::Painter, r: Rect, path: &str, start: f32, speed: f32, px: f32) {
        let peaks = self.peaks(path);
        let Ok(v) = peaks.lock() else { return };
        let vis = r.intersect(p.clip_rect());
        let mut x = vis.left();
        while x < vis.right() {
            let i = ((start + (x - r.left()) / px * speed) * 100.0) as usize;
            let j = i + (speed * 200.0 / px) as usize + 1;
            let h = v.get(i..j.min(v.len())).map_or(0.0, |s| s.iter().copied().fold(0.0, f32::max)) * r.height() / 2.0;
            p.vline(x, r.center().y - h..=r.center().y + h, (1.0, Color32::from_white_alpha(150)));
            x += 2.0;
        }
    }

    pub fn timeline(&mut self, ui: &mut egui::Ui) {
        let px = self.zoom;
        let lanes = self.sounds.iter().map(|s| s.lane + 1).max().unwrap_or(0);
        egui::ScrollArea::both().show(ui, |ui| {
            let width = (self.total() * px + 100.0).max(ui.available_width());
            let (res, p) = ui.allocate_painter(vec2(width, 80.0 + lanes as f32 * 44.0), Sense::click_and_drag());
            let (left, top) = (res.rect.left(), res.rect.top());
            let font = egui::FontId::proportional(12.0);
            let mut x = left;
            for i in 0..self.clips.len() {
                let c = self.clips[i].clone();
                let r = Rect::from_min_size(pos2(x, top + 10.0), vec2((c.len() * px - 2.0).max(1.0), 62.0));
                x += c.len() * px;
                if !r.intersects(p.clip_rect()) { continue; }
                p.rect_filled(r, 4.0, if self.sel == Some(i) && self.snd.is_none() { Color32::from_rgb(130, 100, 220) } else { Color32::from_rgb(70, 60, 110) });
                if c.has_audio && !c.image { self.wave(&p, Rect::from_min_max(pos2(r.left(), r.top() + 34.0), r.max), &c.path, c.start, c.speed, px); }
                let mark = if c.transition.is_empty() { "" } else { "◆ " };
                p.with_clip_rect(r.intersect(p.clip_rect())).text(r.min + vec2(5.0, 5.0), egui::Align2::LEFT_TOP, format!("{mark}{}", c.name()), font.clone(), Color32::WHITE);
            }
            let rect = |s: &Sound| Rect::from_min_size(pos2(left + s.at * px, top + 78.0 + s.lane as f32 * 44.0), vec2((s.len() * px).max(4.0), 40.0));
            for k in 0..self.sounds.len() {
                let s = self.sounds[k].clone();
                let r = rect(&s);
                if !r.intersects(p.clip_rect()) { continue; }
                let base = if s.voice { Color32::from_rgb(150, 90, 40) } else { Color32::from_rgb(30, 110, 100) };
                p.rect_filled(r, 4.0, base);
                self.wave(&p, r, &s.path, s.start, 1.0, px);
                if self.snd == Some(k) { p.rect_stroke(r, 4.0, (2.0, Color32::WHITE)); }
                let name = std::path::Path::new(&s.path).file_name().unwrap_or_default().to_string_lossy().into_owned();
                p.with_clip_rect(r.intersect(p.clip_rect())).text(r.min + vec2(5.0, 3.0), egui::Align2::LEFT_TOP, name, font.clone(), Color32::WHITE);
            }
            p.vline(left + self.t * px, res.rect.y_range(), (2.0, Color32::WHITE));
            let Some(pos) = res.interact_pointer_pos() else { self.drag = None; return };
            let time = ((pos.x - left) / px).max(0.0);
            if res.drag_started() || res.clicked() {
                let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
                if let Some(k) = self.sounds.iter().position(|s| rect(s).contains(origin)) {
                    let r = rect(&self.sounds[k]);
                    let mode = if origin.x - r.left() < 8.0 { 1 } else if r.right() - origin.x < 8.0 { 2 } else { 0 };
                    self.snapshot();
                    self.snd = Some(k);
                    self.drag = Some((mode, (origin.x - r.left()) / px));
                    return;
                }
                self.snd = None;
                self.drag = None;
            }
            if let (Some((mode, grab)), Some(k)) = (self.drag, self.snd.filter(|&k| k < self.sounds.len())) {
                if !res.dragged() { return; }
                // Snap to the start, playhead and every clip or sound edge.
                let mut marks = vec![0.0, self.t];
                let mut end = 0.0;
                for c in &self.clips { end += c.len(); marks.push(end); }
                for (j, s) in self.sounds.iter().enumerate() { if j != k { marks.extend([s.at, s.at + s.len()]); } }
                let snap = |v: f32| marks.iter().copied().find(|m| (m - v).abs() * px < 8.0).unwrap_or(v);
                let s = &mut self.sounds[k];
                match mode {
                    1 => { let d = (snap(time) - s.at).clamp((-s.start).max(-s.at), s.len() - 0.1); s.at += d; s.start += d; }
                    2 => s.end = (s.start + snap(time) - s.at).clamp(s.start + 0.1, s.source_len),
                    _ => {
                        let at = (time - grab).max(0.0);
                        let tail = snap(at + s.len()) - s.len();
                        s.at = if snap(at) != at { snap(at) } else { tail.max(0.0) };
                        s.lane = ((pos.y - top - 78.0) / 44.0).clamp(0.0, lanes as f32) as usize;
                    }
                }
                self.player = None;
            } else {
                self.player = None;
                self.t = time.min(self.total());
                self.sel = self.locate().map(|l| l.0);
                self.dirty = true;
            }
        });
    }
}

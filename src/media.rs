use serde::{Deserialize, Serialize};
use std::process::{Command, Stdio};

#[derive(Clone, Serialize, Deserialize)]
pub struct Clip {
    pub path: String,
    pub image: bool,
    pub has_audio: bool,
    pub source_len: f32,
    pub start: f32,
    pub end: f32,
    pub speed: f32,
    pub volume: f32,
    pub scale: f32,
    pub opacity: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub fade: f32,
    #[serde(default)] pub labels: Vec<Label>,
    #[serde(default)] pub fx: crate::home::Fx,
    #[serde(default)] pub transition: String,
    #[serde(default)] pub trans_len: f32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Label { pub text: String, pub x: f32, pub y: f32, pub size: f32, pub color: [u8; 3], pub anim: u8, pub sticker: bool, pub boxed: bool, pub from: f32, pub to: f32 }
impl Default for Label {
    fn default() -> Self { Label { text: String::new(), x: 0.5, y: 0.8, size: 0.09, color: [255; 3], anim: 0, sticker: false, boxed: false, from: 0.0, to: 0.0 } }
}
impl Label {
    fn filter(&self, h: u32) -> String {
        if self.text.is_empty() { return String::new(); }
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&self.text, &mut hash);
        let file = format!("t{:x}.txt", std::hash::Hasher::finish(&hash));
        let _ = std::fs::write(work_dir().join(&file), &self.text);
        let [r, g, b] = self.color;
        let back = if self.boxed { ":box=1:boxcolor=black@0.6:boxborderw=10" } else { "" };
        let font = if self.sticker { "emoji.ttf" } else { "ui.ttf" };
        let (from, to) = (self.from, if self.to > 0.0 { self.to } else { 1e6 });
        let extra = if self.anim == 1 { format!(":alpha='clip((t-{from})/0.6,0,1)'") } else { String::new() };
        let slide = if self.anim == 2 { format!("+h*0.2*clip(1-(t-{from})/0.6,0,1)") } else { String::new() };
        format!(",drawtext=fontfile={font}:textfile={file}:expansion=none:fontsize={}:fontcolor=0x{r:02x}{g:02x}{b:02x}:borderw=2{back}:x=w*{}-tw/2:y='h*{}-th/2{slide}':enable='between(t,{from},{to})'{extra}",
            (self.size * h as f32) as u32, self.x, self.y)
    }
}

/// FFmpeg runs here, so font and text files need no path escaping.
pub fn work_dir() -> std::path::PathBuf {
    let d = std::env::temp_dir().join("shadow-editor");
    let _ = std::fs::create_dir_all(&d);
    d
}

impl Clip {
    pub fn len(&self) -> f32 { (self.end - self.start) / self.speed }
    pub fn name(&self) -> String {
        std::path::Path::new(&self.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
    /// Keeps title and sticker timing in place when the clip's start moves.
    pub fn shift(&mut self, by: f32) {
        self.labels.retain(|l| l.to <= 0.0 || l.to > by);
        for l in &mut self.labels { l.from = (l.from - by).max(0.0); if l.to > 0.0 { l.to -= by; } }
    }
    pub fn input(&self, cmd: &mut Command, offset: f32) {
        if self.path.is_empty() { cmd.args(["-f", "lavfi", "-t", &(self.len() - offset).max(0.05).to_string(), "-i", "color=black:s=64x36:r=30"]); return; }
        if self.image { cmd.args(["-loop", "1"]); } else { cmd.args(["-ss", &(self.start + offset * self.speed).to_string()]); }
        cmd.args(["-t", &((self.len() - offset).max(0.05) * self.speed).to_string(), "-i", &self.path]);
    }
    /// Same filter chain for preview and export, so they match.
    pub fn video_filter(&self, w: u32, h: u32, fps: u32, offset: f32) -> String {
        let mut f = format!(
            "setpts=(PTS-STARTPTS)/{sp}+{offset}/TB,scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2,\
             scale=trunc(iw*{z}/2)*2:trunc(ih*{z}/2)*2,pad=max(iw\\,{w}):max(ih\\,{h}):(ow-iw)/2:(oh-ih)/2,crop={w}:{h},\
             eq=brightness={b}:contrast={c}:saturation={s},format=rgb24,colorchannelmixer=rr={o}:gg={o}:bb={o}{labels}",
            labels = self.labels.iter().map(|l| l.filter(h)).collect::<String>(),
            sp = self.speed, z = self.scale, b = self.brightness, c = self.contrast, s = self.saturation, o = self.opacity);
        if self.fade > 0.0 {
            f += &format!(",fade=t=in:st=0:d={d},fade=t=out:st={out}:d={d}", d = self.fade, out = (self.len() - self.fade).max(0.0));
        }
        f + &format!(",setpts=PTS-STARTPTS,fps={fps},setsar=1,format=yuv420p")
    }
}

/// FFmpeg tools shipped beside the app, else from PATH. No console windows on Windows.
pub fn tool(name: &str) -> Command {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let local = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(&file))).filter(|p| p.is_file());
    #[allow(unused_mut)]
    let mut cmd = local.map_or_else(|| Command::new(name), Command::new);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    cmd.current_dir(work_dir());
    cmd
}

/// Adds the inputs for clip `i` and returns a graph ending in [v{i}].
/// A transition blends from the previous clip's last frame, so timing and audio stay put.
pub fn video_graph(cmd: &mut Command, clips: &[Clip], i: usize, next: &mut usize, (w, h): (u32, u32), fps: u32, offset: f32) -> String {
    let c = &clips[i];
    let d = c.trans_len.min(c.len());
    let n = *next;
    if i == 0 || c.transition.is_empty() || offset >= d {
        c.input(cmd, offset);
        *next += 1;
        return format!("[{n}:v]{}[v{i}];", c.video_filter(w, h, fps, offset));
    }
    c.input(cmd, 0.0);
    let mut p = clips[i - 1].clone();
    p.fade = 0.0;
    let end = p.len();
    p.labels.retain(|l| l.to <= 0.0 || l.to >= end);
    for l in &mut p.labels { l.anim = 0; l.from = 0.0; l.to = 0.0; }
    p.start = (p.end - 0.1 * p.speed).max(p.start);
    p.input(cmd, 0.0);
    *next += 2;
    format!("[{n}:v]{}[m{i}];[{}:v]{},tpad=stop_mode=clone:stop_duration={d},trim=duration={d},fps={fps}[p{i}];[p{i}][m{i}]xfade=transition={}:duration={d}:offset=0,trim=start={offset},setpts=PTS-STARTPTS[v{i}];",
        c.video_filter(w, h, fps, 0.0), n + 1, p.video_filter(w, h, fps, 0.0), c.transition)
}

pub fn probe(path: &str) -> Option<Clip> {
    let out = tool("ffprobe")
        .args(["-v", "error", "-show_entries", "stream=codec_type:format=duration", "-of", "default=nw=1", path])
        .stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !text.contains("codec_type=video") { return None; }
    let ext = path.rsplit('.').next().unwrap_or("").to_lowercase();
    let image = ["png", "jpg", "jpeg", "bmp", "webp"].contains(&ext.as_str());
    let dur = if image { 5.0 } else {
        text.lines().find_map(|l| l.strip_prefix("duration="))?.parse().ok()?
    };
    Some(Clip {
        path: path.into(), image, has_audio: text.contains("codec_type=audio"),
        source_len: if image { 3600.0 } else { dur }, start: 0.0, end: dur, speed: 1.0, volume: 1.0,
        scale: 1.0, opacity: 1.0, brightness: 0.0, contrast: 1.0, saturation: 1.0, fade: 0.0,
        labels: Vec::new(), fx: Default::default(),
        transition: String::new(), trans_len: 0.8,
    })
}

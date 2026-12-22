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
}

impl Clip {
    pub fn len(&self) -> f32 { (self.end - self.start) / self.speed }
    pub fn name(&self) -> String {
        std::path::Path::new(&self.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
    pub fn input(&self, cmd: &mut Command, offset: f32) {
        if self.image { cmd.args(["-loop", "1"]); } else { cmd.args(["-ss", &(self.start + offset * self.speed).to_string()]); }
        cmd.args(["-t", &((self.len() - offset).max(0.05) * self.speed).to_string(), "-i", &self.path]);
    }
    /// Same filter chain for preview and export, so they match.
    pub fn video_filter(&self, w: u32, h: u32, fps: u32, offset: f32) -> String {
        let mut f = format!(
            "setpts=(PTS-STARTPTS)/{sp}+{offset}/TB,scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2,\
             scale=trunc(iw*{z}/2)*2:trunc(ih*{z}/2)*2,pad=max(iw\\,{w}):max(ih\\,{h}):(ow-iw)/2:(oh-ih)/2,crop={w}:{h},\
             eq=brightness={b}:contrast={c}:saturation={s},format=rgb24,colorchannelmixer=rr={o}:gg={o}:bb={o}",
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
    cmd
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
    })
}

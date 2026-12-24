//! Multitrack timeline, overlays, magnet, snapping and markers.
use crate::{audio::Sound, App, Clip};
use eframe::egui::{self, pos2, vec2, Color32, Rect, Sense};
use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive(Clone, Serialize, Deserialize)]
pub struct Over { pub clip: Clip, pub at: f32, pub lane: usize, pub x: f32, pub y: f32, pub rotation: f32, #[serde(default)] pub keys: Vec<crate::home::Key>, #[serde(default)] pub ease: bool }

pub fn gap(len: f32) -> Clip {
    Clip { path: String::new(), image: true, has_audio: false, source_len: 36000.0, start: 0.0, end: len, speed: 1.0, volume: 1.0,
        scale: 1.0, opacity: 1.0, brightness: 0.0, contrast: 1.0, saturation: 1.0, fade: 0.0, labels: Vec::new(), fx: Default::default(), transition: String::new(), trans_len: 0.8 }
}

/// Lays overlays on `[base]`, a stream that starts at timeline time `t0`. Ends in [out].
pub fn composite(cmd: &mut Command, overs: &[Over], base: &str, t0: f32, next: &mut usize, w: u32, fps: u32) -> String {
    let (mut g, mut last) = (String::new(), base.to_string());
    let mut order: Vec<&Over> = overs.iter().filter(|o| o.at + o.clip.len() > t0).collect();
    order.sort_by_key(|o| o.lane);
    for (k, o) in order.iter().enumerate() {
        let c = &o.clip;
        let (skip, rel) = ((t0 - o.at).max(0.0), (o.at - t0).max(0.0));
        c.input(cmd, skip);
        let [kr, kg, kb] = c.fx.key_color;
        let key = if c.fx.key { format!("chromakey=0x{kr:02x}{kg:02x}{kb:02x}:{}:0.08,", c.fx.key_sim) } else { String::new() };
        let inside = match c.fx.mask { 1 => "lte(hypot(X-W/2,Y-H/2),min(W,H)/2)", 2 => "lt(abs(X-W/2),W*0.35)*lt(abs(Y-H/2),H*0.35)", _ => "" };
        let mask = if inside.is_empty() { String::new() } else { format!(",geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='alpha(X,Y)*{inside}'") };
        let (mut x, mut y, mut zoom) = (o.x.to_string(), o.y.to_string(), String::new());
        if !o.keys.is_empty() {
            let v = format!("(t-{rel}+{skip})");
            x = crate::home::curve(&o.keys, |k| k.x, &v, o.ease);
            y = crate::home::curve(&o.keys, |k| k.y, &v, o.ease);
            let z = crate::home::curve(&o.keys, |k| k.scale, &format!("(t+{skip})"), o.ease);
            zoom = format!("scale=w='max(2,trunc(iw*({z})/{}/2)*2)':h=-2:eval=frame,", c.scale);
        }
        g += &format!("[{next}:v]setpts=PTS-STARTPTS,fps={fps},scale={}:-2,{key}format=rgba,eq=brightness={}:contrast={}:saturation={},format=rgba,colorchannelmixer=aa={}{mask},rotate={r}:ow=rotw({r}):oh=roth({r}):c=none,{zoom}setpts=PTS+{rel}/TB[o{k}];",
            ((w as f32 * c.scale * 0.5) as u32 / 2 * 2).max(2), c.brightness, c.contrast, c.saturation, c.opacity, r = o.rotation.to_radians());
        g += &format!("{last}[o{k}]overlay=x='W*({x})-w/2':y='H*({y})-h/2':eof_action=pass:enable='between(t,{rel},{})'[b{k}];", rel + c.len() - skip);
        last = format!("[b{k}]");
        *next += 1;
    }
    g + &format!("{last}format=yuv420p[out]")
}

impl App {
    /// Audio tracks plus the sound of video overlays.
    pub fn all_sounds(&self) -> Vec<Sound> {
        let mut all = self.sounds.clone();
        all.extend(self.overs.iter().filter(|o| o.clip.has_audio && !o.clip.image).map(|o| Sound {
            path: o.clip.path.clone(), at: o.at, start: o.clip.start, end: o.clip.end, volume: o.clip.volume, voice: true, ..Sound::default() }));
        all
    }
    pub fn add_overlay(&mut self, clip: Clip) {
        self.snapshot();
        let (at, len) = (self.t, clip.len());
        let lane = (0..).find(|&l| !self.overs.iter().any(|o| o.lane == l && at < o.at + o.clip.len() && at + len > o.at)).unwrap_or(0);
        self.overs.push(Over { clip, at, lane, x: 0.75, y: 0.25, rotation: 0.0, keys: Vec::new(), ease: true });
        self.over = Some(self.overs.len() - 1);
        self.snd = None;
    }
    pub fn marker(&mut self) {
        let (t, before) = (self.t, self.markers.len());
        self.markers.retain(|m| (m - t).abs() > 0.1);
        if before == self.markers.len() { self.markers.push(t); }
    }
    /// Split (0), delete left (1), delete right (2) or duplicate (3) the selected overlay.
    pub fn cut_overlay(&mut self, mode: u8) -> bool {
        let Some(k) = self.over.filter(|&k| k < self.overs.len()) else { return false };
        let o = self.overs[k].clone();
        let cut = self.t - o.at;
        if mode != 3 && (cut < 0.05 || o.clip.len() - cut < 0.05) { return true; }
        self.snapshot();
        let mut b = o.clone();
        match mode {
            0 => { self.overs[k].clip.end = o.clip.start + cut; b.clip.start += cut; b.at = self.t; self.overs.push(b); }
            1 => { self.overs[k].clip.start += cut; self.overs[k].at = self.t; }
            2 => self.overs[k].clip.end = o.clip.start + cut,
            _ => { b.at += b.clip.len(); self.overs.push(b); self.over = Some(self.overs.len() - 1); }
        }
        true
    }
    pub fn tidy(&mut self) {
        let mut i = 1;
        while i < self.clips.len() {
            if self.clips[i].path.is_empty() && self.clips[i - 1].path.is_empty() { let g = self.clips.remove(i); self.clips[i - 1].end += g.len(); } else { i += 1; }
        }
        while self.clips.last().is_some_and(|c| c.path.is_empty()) { self.clips.pop(); }
    }
    pub fn remove_main(&mut self, i: usize) {
        if self.magnet { self.clips.remove(i); } else { self.clips[i] = gap(self.clips[i].len()); self.tidy(); }
    }
    fn move_main(&mut self, i: usize, to: f32) {
        let c = self.clips[i].clone();
        self.remove_main(i);
        let mut s = 0.0;
        for j in 0..self.clips.len() {
            let len = self.clips[j].len();
            if to < s + len {
                if !self.magnet && self.clips[j].path.is_empty() {
                    let (before, after) = (to - s, s + len - to - c.len());
                    self.clips.remove(j);
                    let parts = [(before > 0.05).then(|| gap(before)), Some(c), (after > 0.05).then(|| gap(after))];
                    for (n, p) in parts.into_iter().flatten().enumerate() { self.clips.insert(j + n, p); }
                } else {
                    self.clips.insert(if to < s + len / 2.0 { j } else { j + 1 }, c);
                }
                return self.tidy();
            }
            s += len;
        }
        if !self.magnet && to - s > 0.05 { self.clips.push(gap(to - s)); }
        self.clips.push(c);
        self.tidy();
    }
    pub fn delete_selected(&mut self) {
        if let Some(k) = self.over.filter(|&k| k < self.overs.len()) { self.snapshot(); self.overs.remove(k); self.over = None; }
        else if let Some(k) = self.snd.filter(|&k| k < self.sounds.len()) { self.snapshot(); self.sounds.remove(k); self.snd = None; }
        else { self.delete(); }
    }
    pub fn overlay_panel(&mut self, ui: &mut egui::Ui, k: usize) {
        let before = self.overs[k].clone();
        let o = &mut self.overs[k];
        ui.heading("Overlay");
        ui.label("Drag on the preview to move it");
        let max = o.clip.source_len;
        let c = &mut o.clip;
        let mut r = Vec::new();
        for (v, range, name) in [(&mut c.scale, 0.1..=2.0, "Scale"), (&mut o.rotation, -180.0..=180.0, "Rotation"), (&mut c.opacity, 0.0..=1.0, "Opacity"),
            (&mut c.volume, 0.0..=2.0, "Volume"), (&mut c.brightness, -0.5..=0.5, "Brightness"), (&mut c.contrast, 0.0..=2.0, "Contrast"),
            (&mut c.saturation, 0.0..=3.0, "Saturation"), (&mut c.start, 0.0..=max - 0.1, "Trim start"), (&mut c.end, 0.1..=max, "Trim end")] {
            r.push(ui.add(egui::Slider::new(v, range).text(name)));
        }
        c.end = c.end.max(c.start + 0.1);
        let mut o2 = self.overs[k].clone();
        if self.effects(ui, &mut o2) { self.snapshot(); self.overs[k] = o2; self.player = None; self.dirty = true; }
        if r.iter().any(|r| r.drag_started()) { let mut old = self.state(); old.2[k] = before; self.undo.push(old); }
        if r.iter().any(|r| r.changed()) { self.player = None; self.dirty = true; }
    }

    pub fn timeline(&mut self, ui: &mut egui::Ui) {
        let px = self.zoom;
        let top_lanes = self.overs.iter().map(|o| o.lane + 1).max().unwrap_or(0);
        let low_lanes = self.sounds.iter().map(|s| s.lane + 1).max().unwrap_or(0);
        egui::ScrollArea::both().show(ui, |ui| {
            let width = (self.total() * px + 300.0).max(ui.available_width());
            let (res, p) = ui.allocate_painter(vec2(width, 90.0 + (top_lanes + low_lanes) as f32 * 44.0), Sense::click_and_drag());
            let (left, top) = (res.rect.left(), res.rect.top() + 8.0);
            let main_y = top + top_lanes as f32 * 44.0;
            // Every item as (kind, index, rectangle): 0 main, 1 overlay, 2 audio.
            let mut items = Vec::new();
            let mut s = 0.0;
            for (i, c) in self.clips.iter().enumerate() {
                items.push((0u8, i, Rect::from_min_size(pos2(left + s * px, main_y), vec2((c.len() * px - 2.0).max(2.0), 62.0))));
                s += c.len();
            }
            for (k, o) in self.overs.iter().enumerate() {
                items.push((1, k, Rect::from_min_size(pos2(left + o.at * px, main_y - 44.0 * (o.lane + 1) as f32), vec2((o.clip.len() * px).max(4.0), 40.0))));
            }
            for (k, a) in self.sounds.iter().enumerate() {
                items.push((2, k, Rect::from_min_size(pos2(left + a.at * px, main_y + 68.0 + a.lane as f32 * 44.0), vec2((a.len() * px).max(4.0), 40.0))));
            }
            for &(kind, i, r) in &items {
                if !r.intersects(p.clip_rect()) { continue; }
                let (path, start, speed, mut name) = match kind {
                    0 => { let c = &self.clips[i]; (c.path.clone(), c.start, c.speed, format!("{}{}", if c.transition.is_empty() { "" } else { "◆ " }, c.name())) }
                    1 => { let c = &self.overs[i].clip; (c.path.clone(), c.start, 1.0, c.name()) }
                    _ => { let a = &self.sounds[i]; (a.path.clone(), a.start, 1.0, std::path::Path::new(&a.path).file_name().unwrap_or_default().to_string_lossy().into_owned()) }
                };
                let selected = match kind { 0 => self.sel == Some(i) && self.over.is_none() && self.snd.is_none(), 1 => self.over == Some(i), _ => self.snd == Some(i) };
                let color = if path.is_empty() { Color32::from_gray(35) } else { [Color32::from_rgb(85, 65, 150), Color32::from_rgb(140, 55, 100), Color32::from_rgb(30, 110, 100)][kind as usize] };
                p.rect_filled(r, 5.0, color);
                if kind < 2 && !path.is_empty() {
                    if let Some(t) = self.thumb(p.ctx(), &path) {
                        let at = Rect::from_min_size(r.min, vec2(r.height() * 1.78, r.height()));
                        p.with_clip_rect(r.intersect(p.clip_rect())).image(t.id(), at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::from_white_alpha(150));
                    }
                }
                let audible = match kind { 0 => self.clips[i].has_audio && !self.clips[i].image, 1 => false, _ => true };
                if audible { self.wave(&p, Rect::from_min_max(pos2(r.left(), r.top() + if kind == 0 { 30.0 } else { 0.0 }), r.max), &path, start, speed, px); }
                if selected { p.rect_stroke(r, 5.0, (2.0, Color32::WHITE)); }
                if path.is_empty() { name = "Gap".into(); }
                p.with_clip_rect(r.intersect(p.clip_rect())).text(r.min + vec2(6.0, 4.0), egui::Align2::LEFT_TOP, name, egui::FontId::proportional(12.0), Color32::WHITE);
            }
            for &m in &self.markers { p.vline(left + m * px, res.rect.y_range(), (1.0, Color32::YELLOW)); }
            p.vline(left + self.t * px, res.rect.y_range(), (2.0, Color32::WHITE));
            let pointer = res.interact_pointer_pos();
            if let Some(pos) = pointer {
                if res.drag_started() || res.clicked() {
                    let o = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
                    self.drag = None;
                    if let Some(&(kind, i, r)) = items.iter().rev().find(|x| x.2.contains(o)) {
                        let mode = if o.x - r.left() < 8.0 { 1 } else if r.right() - o.x < 8.0 { 2 } else { 0 };
                        self.sel = (kind == 0).then_some(i);
                        self.over = (kind == 1).then_some(i);
                        self.snd = (kind == 2).then_some(i);
                        if res.drag_started() { self.snapshot(); self.drag = Some((kind, mode, (o.x - r.left()) / px)); }
                    } else { self.sel = None; self.over = None; self.snd = None; }
                }
            }
            let Some(pos) = pointer.or_else(|| ui.input(|i| i.pointer.latest_pos())) else { return };
            let time = ((pos.x - left) / px).max(0.0);
            // Snap candidates: zero, playhead, markers and every edge.
            let mut marks = self.markers.clone();
            marks.extend([0.0, self.t]);
            for &(_, _, r) in &items { marks.extend([(r.left() - left) / px, (r.right() - left + 2.0) / px]); }
            let (on, own) = (self.snap, self.drag.and_then(|d| items.iter().find(|x| x.0 == d.0 && Some(x.1) == [self.sel, self.over, self.snd][d.0 as usize])).map(|x| x.2));
            if let Some(r) = own { let (a, b) = ((r.left() - left) / px, (r.right() - left + 2.0) / px); marks.retain(|m| (m - a).abs() > 0.001 && (m - b).abs() > 0.001); }
            let snap = |v: f32| if on { marks.iter().copied().find(|m| (m - v).abs() * px < 8.0).unwrap_or(v) } else { v };
            let Some((kind, mode, grab)) = self.drag else {
                if pointer.is_some() && self.sel.is_none() && self.over.is_none() && self.snd.is_none() || res.clicked() {
                    self.player = None; self.t = snap(time).min(self.total()); self.dirty = true;
                }
                return;
            };
            let at = (time - grab).max(0.0);
            let moved = if snap(at) != at { snap(at) } else { let len = own.map_or(0.0, |r| r.width() / px); (snap(at + len) - len).max(0.0) };
            let released = res.drag_stopped();
            if released { self.drag = None; }
            self.player = None;
            self.dirty = true;
            match (kind, self.sel, self.over, self.snd) {
                (0, Some(i), ..) if i < self.clips.len() => {
                    if mode == 0 {
                        p.vline(left + moved * px, res.rect.y_range(), (2.0, Color32::LIGHT_BLUE));
                        if released { self.move_main(i, moved); self.sel = None; }
                    } else {
                        let start_at: f32 = self.clips[..i].iter().map(Clip::len).sum();
                        let c = &mut self.clips[i];
                        let edge = (snap(time) - start_at) * c.speed;
                        if mode == 2 { c.end = (c.start + edge).clamp(c.start + 0.1, c.source_len); }
                        else if res.dragged() { let d = (res.drag_delta().x / px * c.speed).clamp(-c.start, c.end - c.start - 0.1); c.shift(d / c.speed); c.start += d; }
                    }
                }
                (1, _, Some(k), _) if k < self.overs.len() => {
                    let o = &mut self.overs[k];
                    match mode {
                        1 => { let d = (snap(time) - o.at).clamp((-o.clip.start).max(-o.at), o.clip.len() - 0.1); o.at += d; o.clip.start += d; }
                        2 => o.clip.end = (o.clip.start + snap(time) - o.at).clamp(o.clip.start + 0.1, o.clip.source_len),
                        _ => { o.at = moved; o.lane = ((main_y - pos.y) / 44.0).clamp(0.0, top_lanes as f32) as usize; }
                    }
                }
                (2, _, _, Some(k)) if k < self.sounds.len() => {
                    let a = &mut self.sounds[k];
                    match mode {
                        1 => { let d = (snap(time) - a.at).clamp((-a.start).max(-a.at), a.len() - 0.1); a.at += d; a.start += d; }
                        2 => a.end = (a.start + snap(time) - a.at).clamp(a.start + 0.1, a.source_len),
                        _ => { a.at = moved; a.lane = ((pos.y - main_y - 68.0) / 44.0).clamp(0.0, low_lanes as f32) as usize; }
                    }
                }
                _ => {}
            }
        });
    }
}

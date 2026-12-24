//! Home screen, settings, theme, cached previews, masks, keyframes and speed ramps.
use crate::{timeline::Over, tool, App};
use eframe::egui::{self, pos2, vec2, Color32, Rect};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Fx { pub key: bool, pub key_color: [u8; 3], pub key_sim: f32, pub mask: u8 }
#[derive(Clone, Serialize, Deserialize)]
pub struct Key { pub t: f32, pub x: f32, pub y: f32, pub scale: f32 }

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings { pub light: bool, pub accent: [u8; 3], pub zoom: f32, pub res: u32, pub fps: u32 }
impl Default for Settings { fn default() -> Self { Settings { light: false, accent: [124, 92, 255], zoom: 1.0, res: 720, fps: 30 } } }

pub type Art = (Arc<Mutex<Vec<u8>>>, Option<egui::TextureHandle>);

fn folder() -> std::path::PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map_or_else(std::env::temp_dir, Into::into);
    let d = home.join("Shadow Projects");
    let _ = std::fs::create_dir_all(&d);
    d
}
pub fn load_settings() -> Settings {
    std::fs::read_to_string(folder().join("settings.json")).ok().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

/// Piecewise keyframe expression over the variable `v`.
pub fn curve(keys: &[Key], get: fn(&Key) -> f32, v: &str, ease: bool) -> String {
    let mut e = get(&keys[keys.len() - 1]).to_string();
    for p in keys.windows(2).rev() {
        let (a, b) = (&p[0], &p[1]);
        let mut u = format!("clip(({v}-{})/{},0,1)", a.t, (b.t - a.t).max(0.01));
        if ease { u = format!("(0.5-0.5*cos(PI*{u}))"); }
        e = format!("if(lt({v},{}),{}+({})*{u},{e})", b.t, get(a), get(b) - get(a));
    }
    e
}

impl App {
    pub fn theme(&self, ctx: &egui::Context) {
        let s = &self.settings;
        let mut v = if s.light { egui::Visuals::light() } else { egui::Visuals::dark() };
        let [r, g, b] = s.accent;
        v.selection.bg_fill = Color32::from_rgb(r, g, b);
        v.selection.stroke.color = Color32::WHITE;
        if !s.light { v.panel_fill = Color32::from_rgb(20, 20, 26); v.window_fill = Color32::from_rgb(28, 28, 36); }
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] { w.rounding = 8.0.into(); }
        ctx.set_visuals(v);
        ctx.style_mut(|st| { st.spacing.button_padding = vec2(10.0, 5.0); st.spacing.item_spacing = vec2(8.0, 6.0); });
        ctx.set_zoom_factor(s.zoom);
    }

    /// Runs FFmpeg once per key in the background and returns the picture when ready.
    pub fn art(&mut self, ctx: &egui::Context, key: String, args: Vec<String>, w: usize, h: usize) -> Option<egui::TextureHandle> {
        let entry = self.art_cache.entry(key.clone()).or_insert_with(|| {
            let data: Arc<Mutex<Vec<u8>>> = Default::default();
            let (share, ctx) = (data.clone(), ctx.clone());
            std::thread::spawn(move || {
                if let Ok(o) = tool("ffmpeg").args(["-v", "error"]).args(args).args(["-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"]).output() {
                    if let Ok(mut d) = share.lock() { *d = o.stdout; }
                    ctx.request_repaint();
                }
            });
            (data, None)
        });
        if entry.1.is_none() {
            let d = entry.0.lock().ok()?;
            if d.len() == w * h * 3 { entry.1 = Some(ctx.load_texture(key, egui::ColorImage::from_rgb([w, h], &d), Default::default())); }
        }
        entry.1.clone()
    }
    pub fn thumb(&mut self, ctx: &egui::Context, path: &str) -> Option<egui::TextureHandle> {
        let args = ["-i", path, "-vf", "scale=96:54:force_original_aspect_ratio=increase,crop=96:54"].map(String::from).to_vec();
        self.art(ctx, path.to_string(), args, 96, 54)
    }
    /// Animated tile made with the real FFmpeg transition.
    pub fn transition_tile(&mut self, ui: &mut egui::Ui, name: &str, on: bool) -> egui::Response {
        let graph = format!("[0]format=yuv420p[a];[1]format=yuv420p[b];[a][b]xfade=transition={name}:duration=1:offset=0,tile=8x1");
        let args = ["-f", "lavfi", "-i", "color=0x7c5cff:s=80x45:r=8:d=1", "-f", "lavfi", "-i", "testsrc2=s=80x45:r=8:d=1", "-filter_complex", &graph].map(String::from).to_vec();
        let tex = if name.is_empty() { None } else { self.art(ui.ctx(), format!("tr-{name}"), args, 640, 45) };
        let (rect, r) = ui.allocate_exact_size(vec2(80.0, 60.0), egui::Sense::click());
        let pic = Rect::from_min_size(rect.min, vec2(80.0, 45.0));
        ui.painter().rect_filled(pic, 4.0, Color32::from_gray(50));
        if let Some(t) = tex {
            let f = (ui.input(|i| i.time) * 6.0) as usize % 8;
            ui.painter().image(t.id(), pic, Rect::from_min_max(pos2(f as f32 / 8.0, 0.0), pos2((f + 1) as f32 / 8.0, 1.0)), Color32::WHITE);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(160));
        }
        if on { ui.painter().rect_stroke(pic, 4.0, (2.0, Color32::WHITE)); }
        ui.painter().text(pos2(rect.center().x, rect.bottom()), egui::Align2::CENTER_BOTTOM, if name.is_empty() { "none" } else { name }, egui::FontId::proportional(11.0), ui.visuals().text_color());
        r
    }

    pub fn save(&mut self) {
        let Some(p) = &self.file else { return };
        let ok = serde_json::to_string(&(&self.clips, self.ratio, &self.sounds, &self.overs)).ok().and_then(|j| std::fs::write(p, j).ok()).is_some();
        self.status = if ok { "Saved" } else { "Could not save" }.into();
    }
    fn open(&mut self, path: std::path::PathBuf) {
        let json = std::fs::read_to_string(&path).unwrap_or_default();
        if !self.load(&json) { return; }
        self.file = Some(path);
        self.editing = true;
        self.dirty = true;
    }

    pub fn home(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(20.0);
            ui.label(egui::RichText::new("Shadow Editor").size(40.0).strong());
            ui.label("Free and open source video editing");
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.new_name).hint_text("Project name"));
                if ui.button("+ New project").clicked() {
                    let name: String = self.new_name.chars().filter(|c| c.is_alphanumeric() || " -_".contains(*c)).collect();
                    let path = folder().join(format!("{}.shadow", if name.trim().is_empty() { "Untitled" } else { name.trim() }));
                    if path.exists() { self.status = "That name is taken".into(); }
                    else if std::fs::write(&path, "[[],0,[],[]]").is_ok() { self.new_name.clear(); self.undo.clear(); self.redo.clear(); self.open(path); }
                }
                if ui.button("Open file").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("Shadow project", &["shadow"]).pick_file() { self.open(p); }
                }
            });
            ui.colored_label(Color32::LIGHT_RED, &self.status);
            ui.collapsing("Settings", |ui| {
                let s = &mut self.settings;
                ui.checkbox(&mut s.light, "Light theme");
                ui.horizontal(|ui| { ui.label("Accent color"); ui.color_edit_button_srgb(&mut s.accent); });
                ui.add(egui::Slider::new(&mut s.zoom, 0.8..=1.5).text("Interface size"));
                ui.add(egui::Slider::new(&mut s.res, 480..=2160).text("Default export height"));
                ui.add(egui::Slider::new(&mut s.fps, 24..=60).text("Default fps"));
                if ui.button("Save settings").clicked() {
                    let _ = serde_json::to_string(s).map(|j| std::fs::write(folder().join("settings.json"), j));
                    (self.res, self.fps) = (self.settings.res, self.settings.fps);
                    self.theme(ui.ctx());
                }
            });
            ui.separator();
            ui.heading("Your projects");
            let mut list: Vec<_> = std::fs::read_dir(folder()).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "shadow")).collect();
            list.sort();
            egui::ScrollArea::vertical().show(ui, |ui| for p in list {
                ui.horizontal(|ui| {
                    let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    if ui.add_sized([320.0, 44.0], egui::Button::new(name)).clicked() { self.undo.clear(); self.redo.clear(); self.open(p.clone()); }
                    let armed = self.confirm.as_ref() == Some(&p);
                    if ui.button(if armed { "Click again to delete" } else { "Delete" }).clicked() {
                        if armed { let _ = std::fs::remove_file(&p); self.confirm = None; } else { self.confirm = Some(p.clone()); }
                    }
                });
            });
        });
    }

    /// Splits the clip into six pieces whose speeds follow the preset.
    pub fn ramp(&mut self, i: usize, speeds: [f32; 6]) {
        let c = self.clips[i].clone();
        let part = (c.end - c.start) / 6.0;
        if part < 0.2 { self.status = "Clip is too short for a ramp".into(); return; }
        self.snapshot();
        self.clips.remove(i);
        for (n, speed) in speeds.into_iter().enumerate() {
            let mut p = c.clone();
            (p.start, p.end, p.speed) = (c.start + part * n as f32, c.start + part * (n + 1) as f32, speed);
            if n > 0 { p.labels.clear(); p.transition.clear(); p.fade = 0.0; }
            self.clips.insert(i + n, p);
        }
    }

    pub fn effects(&mut self, ui: &mut egui::Ui, o: &mut Over) -> bool {
        let mut changed = false;
        let fx = &mut o.clip.fx;
        ui.separator();
        ui.strong("Chroma key and mask");
        if ui.checkbox(&mut fx.key, "Remove a color").changed() { changed = true; if fx.key_sim == 0.0 { (fx.key_color, fx.key_sim) = ([0, 255, 0], 0.15); } }
        if fx.key {
            changed |= ui.color_edit_button_srgb(&mut fx.key_color).changed();
            changed |= ui.add(egui::Slider::new(&mut fx.key_sim, 0.01..=0.5).text("Strength")).changed();
        }
        ui.horizontal(|ui| for (n, name) in ["No mask", "Circle", "Box"].iter().enumerate() { changed |= ui.selectable_value(&mut fx.mask, n as u8, *name).changed(); });
        ui.separator();
        ui.strong("Keyframes (position and scale)");
        let at = (self.t - o.at).clamp(0.0, o.clip.len());
        ui.horizontal(|ui| {
            if ui.button("Add at playhead").clicked() {
                o.keys.retain(|k| (k.t - at).abs() > 0.1);
                o.keys.push(Key { t: at, x: o.x, y: o.y, scale: o.clip.scale });
                o.keys.sort_by(|a, b| a.t.total_cmp(&b.t));
                changed = true;
            }
            if ui.button("Clear").clicked() { o.keys.clear(); changed = true; }
        });
        changed |= ui.checkbox(&mut o.ease, "Smooth easing").changed();
        if o.keys.len() > 1 {
            let (r, p) = ui.allocate_painter(vec2(220.0, 80.0), egui::Sense::hover());
            p.rect_filled(r.rect, 4.0, Color32::from_black_alpha(120));
            let len = o.clip.len();
            for (get, color) in [((|k: &Key| k.x) as fn(&Key) -> f32, Color32::LIGHT_RED), (|k| k.y, Color32::LIGHT_GREEN), (|k| k.scale / 2.0, Color32::LIGHT_BLUE)] {
                let pts: Vec<_> = o.keys.iter().map(|k| pos2(r.rect.left() + k.t / len * r.rect.width(), r.rect.bottom() - get(k).clamp(0.0, 1.0) * r.rect.height())).collect();
                for q in &pts { p.circle_filled(*q, 3.0, color); }
                p.add(egui::Shape::line(pts, (1.5, color)));
            }
            ui.label("Red X, green Y, blue scale");
        }
        changed
    }
}

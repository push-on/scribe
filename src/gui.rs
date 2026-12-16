//! `scribe keys`: a small window to paste, check, order and remove API keys.
use crate::keys::{self, Store, PROVIDERS};
use eframe::egui;
use std::path::PathBuf;
use std::sync::mpsc;

struct Draft {
    label: String,
    key: String,
}

pub struct App {
    models: PathBuf,
    store: Store,
    drafts: Vec<Draft>,
    other_name: String,
    other_key: String,
    status: String,
    busy: bool,
    rx: Option<mpsc::Receiver<String>>,
}

pub fn run(models: PathBuf) -> anyhow::Result<()> {
    let store = Store::open(&models)?;
    let app = App {
        models,
        store,
        drafts: PROVIDERS.iter().map(|_| Draft { label: String::new(), key: String::new() }).collect(),
        other_name: String::new(),
        other_key: String::new(),
        status: "Paste a key, press Add. Keys are encrypted for your Windows account.".into(),
        busy: false,
        rx: None,
    };
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([560.0, 720.0]).with_title("Scribe - API keys"),
        ..Default::default()
    };
    eframe::run_native("Scribe - API keys", opts, Box::new(|_| Ok(Box::new(app)))).map_err(|e| anyhow::anyhow!("{e}"))
}

impl App {
    fn reload(&mut self) {
        if let Ok(s) = Store::open(&self.models) {
            self.store = s;
        }
    }

    /// Checks the key on a worker thread, then saves it.
    fn add(&mut self, provider: String, label: String, key: String, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let models = self.models.clone();
        let ctx = ctx.clone();
        self.busy = true;
        self.status = format!("Checking the {} key...", keys::display(&provider));
        std::thread::spawn(move || {
            let msg = match keys::check(&provider, key.trim()) {
                Err(e) => format!("Not saved: {e}"),
                Ok(note) => match Store::open(&models).and_then(|mut s| s.add(&provider, &label, &key)) {
                    Ok(e) => format!("Saved {} ...{}{}", e.label, e.hint, note.map(|n| format!(" ({n})")).unwrap_or_default()),
                    Err(e) => format!("Not saved: {e}"),
                },
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
        self.rx = Some(rx);
    }

    fn test(&mut self, id: String, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let models = self.models.clone();
        let ctx = ctx.clone();
        self.busy = true;
        self.status = "Testing...".into();
        std::thread::spawn(move || {
            let msg = match Store::open(&models).and_then(|s| {
                let e = s.entries.iter().find(|e| e.id == id).cloned().ok_or_else(|| anyhow::anyhow!("gone"))?;
                Ok((e.clone(), s.secret(&e.id)?))
            }) {
                Err(e) => format!("Test failed: {e}"),
                Ok((e, k)) => match keys::check(&e.provider, &k) {
                    Ok(None) => format!("{} ...{} works", e.label, e.hint),
                    Ok(Some(n)) => format!("{} ...{}: {n}", e.label, e.hint),
                    Err(m) => format!("{} ...{}: {m}", e.label, e.hint),
                },
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
        self.rx = Some(rx);
    }

    fn provider_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, idx: Option<usize>, provider: &str, name: &str) {
        let entries: Vec<keys::Entry> = self.store.of(provider).into_iter().cloned().collect();
        ui.horizontal(|ui| {
            ui.heading(name);
            ui.label(format!("{} saved", entries.len()));
        });
        for (n, e) in entries.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("{}.", n + 1));
                ui.label(&e.label);
                ui.monospace(format!("....{}", e.hint));
                if ui.add_enabled(!self.busy, egui::Button::new("Test")).clicked() {
                    self.test(e.id.clone(), ctx);
                }
                if n > 0 && ui.button("Up").on_hover_text("Tried earlier").clicked() {
                    let _ = self.store.move_up(&e.id);
                }
                if ui.button("Remove").clicked() {
                    match self.store.remove(&e.id) {
                        Ok(()) => self.status = format!("Removed {} ...{}", e.label, e.hint),
                        Err(err) => self.status = format!("Could not remove: {err}"),
                    }
                }
            });
        }
        if let Some(i) = idx {
            let busy = self.busy;
            let d = &mut self.drafts[i];
            let mut go = false;
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut d.label).hint_text("name (optional)").desired_width(120.0));
                let r = ui.add(egui::TextEdit::singleline(&mut d.key).password(true).hint_text("paste API key").desired_width(260.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.add_enabled(!busy && !d.key.trim().is_empty(), egui::Button::new("Add")).clicked() || enter) && !d.key.trim().is_empty() {
                    go = true;
                }
            });
            if go {
                let (label, key) = (std::mem::take(&mut d.label), std::mem::take(&mut d.key));
                self.add(provider.to_string(), label, key, ctx);
            }
        }
        ui.separator();
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if let Some(rx) = &self.rx {
            if let Ok(msg) = rx.try_recv() {
                self.status = msg;
                self.busy = false;
                self.rx = None;
                self.reload();
            }
        }
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if self.busy {
                    ui.spinner();
                }
                ui.label(&self.status);
            });
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Several keys per service are tried top to bottom when one is rejected or out of credit.");
            });
            ui.horizontal(|ui| {
                if ui.button("Import from Auto Transcript Pro").clicked() {
                    self.status = match keys::import_autotranscript(&mut self.store) {
                        Ok(v) if v.is_empty() => "Nothing new to import".into(),
                        Ok(v) => format!("Imported: {}", v.join(", ")),
                        Err(e) => format!("Import failed: {e}"),
                    };
                }
                ui.label(format!("Stored in {}", self.models.join("keys").display()));
            });
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (i, (id, name)) in PROVIDERS.iter().enumerate() {
                    self.provider_ui(ui, ctx, Some(i), id, name);
                }
                // keys for services not in the list
                let known: Vec<&str> = PROVIDERS.iter().map(|p| p.0).collect();
                let mut others: Vec<String> = self.store.entries.iter().map(|e| e.provider.clone()).filter(|p| !known.contains(&p.as_str())).collect();
                others.dedup();
                for p in others {
                    self.provider_ui(ui, ctx, None, &p, &p);
                }
                ui.heading("Other service");
                let mut go = false;
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.other_name).hint_text("service name").desired_width(120.0));
                    ui.add(egui::TextEdit::singleline(&mut self.other_key).password(true).hint_text("paste API key").desired_width(260.0));
                    let ready = !self.busy && !self.other_name.trim().is_empty() && !self.other_key.trim().is_empty();
                    go = ui.add_enabled(ready, egui::Button::new("Add")).clicked();
                });
                if go {
                    let p = self.other_name.trim().to_lowercase().replace(' ', "-");
                    let k = std::mem::take(&mut self.other_key);
                    self.other_name.clear();
                    self.add(p, String::new(), k, ctx);
                }
            });
        });
    }
}

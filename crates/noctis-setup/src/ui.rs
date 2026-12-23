//! The setup window.

use crate::PAYLOAD;
use crate::setup::{self, Choices, Env, Report, Stopped};
use eframe::egui::{self, *};
use noctis_shell::{APP_NAME, VERSION, theme::*};
use std::path::PathBuf;
use std::sync::mpsc;

enum Event {
    Step(f32, String),
    Done(Result<Report, Stopped>),
}
enum Page {
    Ask,
    Working(mpsc::Receiver<Event>, f32, String),
    Done(Result<Report, Stopped>),
}
struct Wizard {
    uninstall: bool,
    upgrade: bool,
    exe: PathBuf,
    dir: String,
    want: Choices,
    launch: bool,
    remove_settings: bool,
    page: Page,
    logo: TextureHandle,
    /// Set when starting Noctis or stopping the helper failed.
    trouble: Option<String>,
}

pub fn running_text(helper_only: bool) -> &'static str {
    if helper_only {
        "The Noctis Win+E helper is still running in the background."
    } else {
        "Noctis is still running. Close its window, then try again."
    }
}

pub fn run(uninstall: bool, remove_settings: bool, choices: impl Fn(&Env) -> Choices) -> Result<(), String> {
    let env = Env::real().map_err(|e| e.to_string())?;
    let title = format!("{APP_NAME} {}", if uninstall { "Uninstall" } else { "Setup" });
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([620.0, 540.0])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_icon(window_icon()),
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    let (want, upgrade) = (choices(&env), env.installed());
    eframe::run_native(
        &title,
        options,
        Box::new(move |cc| {
            apply(&cc.egui_ctx);
            let image = ColorImage::from_rgba_unmultiplied([128, 128], &logo_rgba(128));
            Ok(Box::new(Wizard {
                uninstall,
                upgrade,
                exe: env.exe(),
                dir: env.dir.display().to_string(),
                want,
                launch: true,
                remove_settings,
                page: Page::Ask,
                logo: cc.egui_ctx.load_texture("logo", image, TextureOptions::LINEAR),
                trouble: None,
            }))
        }),
    )
    .map_err(|e| e.to_string())
}

fn primary(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(Color32::WHITE)).fill(ACCENT_DEEP).min_size(vec2(110.0, 32.0))
}
fn plain(text: &str) -> Button<'_> {
    Button::new(text).min_size(vec2(90.0, 32.0))
}

impl Wizard {
    fn start(&mut self, ctx: &Context) {
        let (tx, rx) = mpsc::channel();
        let (ctx, uninstall, want) = (ctx.clone(), self.uninstall, self.want);
        let remove_settings = self.remove_settings;
        self.trouble = None;
        self.page = Page::Working(rx, 0.0, "Starting".into());
        std::thread::spawn(move || {
            let mut step = |at: f32, text: &str| {
                let _ = tx.send(Event::Step(at, text.to_owned()));
                ctx.request_repaint();
            };
            let result = match Env::real() {
                Err(e) => Err(Stopped::Failed(e.to_string())),
                Ok(env) if uninstall => setup::uninstall(&env, remove_settings, &mut step),
                Ok(env) => {
                    setup::install(&env, PAYLOAD, want, &mut step).map_err(Stopped::Failed)
                }
            };
            let _ = tx.send(Event::Done(result));
            ctx.request_repaint();
        });
    }

    fn receive(&mut self) {
        let Page::Working(rx, at, step) = &mut self.page else { return };
        loop {
            match rx.try_recv() {
                Ok(Event::Step(a, s)) => (*at, *step) = (a, s),
                Ok(Event::Done(r)) => {
                    self.page = Page::Done(r);
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let text = format!("Setup stopped unexpectedly while at \"{step}\".");
                    self.page = Page::Done(Err(Stopped::Failed(text)));
                    return;
                }
            }
        }
    }

    fn title(&self) -> &'static str {
        match (&self.page, self.uninstall) {
            (Page::Ask, true) => "Remove Noctis",
            (Page::Ask, false) if self.upgrade => "Update Noctis",
            (Page::Ask, false) => "Install Noctis",
            (Page::Working(..), true) => "Removing Noctis",
            (Page::Working(..), false) => "Installing Noctis",
            (Page::Done(Ok(r)), _) if !r.problems.is_empty() => "Finished, with problems",
            (Page::Done(Ok(_)), true) => "Noctis was removed",
            (Page::Done(Ok(_)), false) => "Noctis is ready",
            (Page::Done(Err(_)), true) => "Noctis was not removed",
            (Page::Done(Err(_)), false) => "Noctis was not installed",
        }
    }

    fn choices(&mut self, ui: &mut Ui) {
        let c = &mut self.want;
        let line = if c.default { ACCENT } else { ACCENT_DEEP };
        Frame::new().fill(CARD).stroke(Stroke::new(1.5, line)).corner_radius(8).inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.checkbox(&mut c.default, bold("Replace File Explorer as the default file manager").size(15.0));
            ui.add_space(2.0);
            ui.weak("Folders you open from any program open in Noctis. This is for your Windows account only, and you can undo it at any time in Noctis settings or by uninstalling.");
            ui.add_space(2.0);
            ui.weak("The taskbar, the desktop and Open/Save windows stay with Windows.");
        });
        ui.add_space(8.0);
        Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(8).inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.checkbox(&mut c.win_e, "Win+E opens Noctis");
            ui.weak("A small background helper that starts when you sign in. It only watches for Win+E.");
            ui.add_space(6.0);
            ui.checkbox(&mut c.start_menu, "Start menu shortcuts (Noctis and Noctis Task Manager)");
            ui.checkbox(&mut c.desktop, "Desktop shortcut");
            ui.checkbox(&mut self.launch, "Open Noctis when setup is finished");
        });
        ui.add_space(6.0);
        ui.weak(format!("Installs to {}. No administrator rights needed.", self.dir));
    }

    fn body(&mut self, ui: &mut Ui) {
        match &self.page {
            Page::Ask if self.uninstall => {
                ui.label("This removes Noctis from your Windows account:");
                ui.add_space(4.0);
                for t in [
                    "Folders and Win+E go back to what they opened before, first of all.",
                    "Then the shortcuts and the Noctis program files are removed.",
                    "Other files in the Noctis folder are left alone.",
                ] {
                    ui.label(format!("•  {t}"));
                }
                ui.add_space(8.0);
                ui.checkbox(&mut self.remove_settings, "Remove my settings and pinned folders too");
                ui.add_space(8.0);
                ui.weak(&self.dir);
            }
            Page::Ask => self.choices(ui),
            Page::Working(_, at, step) => {
                ui.add_space(40.0);
                ui.label(step);
                ui.add_space(6.0);
                ui.add(ProgressBar::new(*at).fill(ACCENT).desired_height(10.0));
            }
            Page::Done(Ok(r)) => {
                if !r.problems.is_empty() {
                    ui.label("These steps failed. Everything else is done.");
                    for p in &r.problems {
                        ui.add(Label::new(RichText::new(p).color(BAD)).selectable(true).wrap());
                    }
                    ui.add_space(8.0);
                }
                if !self.uninstall {
                    ui.weak(format!("Installed in {}", self.dir));
                    if self.want.default && r.problems.is_empty() {
                        ui.label("Folders now open in Noctis.");
                    }
                }
                for n in &r.notes {
                    ui.add(Label::new(n).selectable(true).wrap());
                }
            }
            Page::Done(Err(Stopped::Failed(e))) => {
                ui.add(Label::new(RichText::new(e).color(BAD)).selectable(true).wrap());
            }
            Page::Done(Err(Stopped::Running { helper_only })) => {
                ui.label(RichText::new(running_text(*helper_only)).color(WARN));
                ui.label("Nothing was changed.");
                if *helper_only {
                    ui.weak("It has no window to close. \"Stop it and continue\" asks it to exit.");
                }
            }
        }
        if let Some(t) = &self.trouble {
            ui.add_space(8.0);
            ui.label(RichText::new(t).color(BAD));
        }
    }

    fn buttons(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let close = || ctx.send_viewport_cmd(ViewportCommand::Close);
        match &self.page {
            Page::Ask => {
                let go = match (self.uninstall, self.upgrade) {
                    (true, _) => "Uninstall",
                    (false, true) => "Update",
                    (false, false) => "Install",
                };
                if ui.add(primary(go)).clicked() {
                    self.start(&ctx);
                }
                if ui.add(plain("Cancel")).clicked() {
                    close();
                }
            }
            Page::Working(..) => {}
            Page::Done(Ok(_)) => {
                if ui.add(primary("Finish")).clicked() {
                    let opened = if self.launch && !self.uninstall {
                        std::process::Command::new(&self.exe).spawn().map(drop)
                    } else {
                        Ok(())
                    };
                    match opened {
                        Ok(()) => close(),
                        Err(e) => {
                            self.trouble = Some(format!("Noctis could not be started: {e}"));
                            self.launch = false;
                        }
                    }
                }
            }
            Page::Done(Err(why)) => {
                let helper = *why == Stopped::Running { helper_only: true };
                if ui.add(primary(if helper { "Stop it and continue" } else { "Try again" })).clicked() {
                    if !helper || Env::real().is_ok_and(|e| setup::stop_helper(&e)) {
                        self.start(&ctx);
                    } else {
                        self.trouble = Some("The helper did not stop. Sign out of Windows and back in, then try again.".into());
                    }
                }
                if ui.add(plain("Close")).clicked() {
                    close();
                }
            }
        }
    }
}

impl Wizard {
    /// Returns how much taller the page is than the space for it.
    fn show(&mut self, ui: &mut Ui) -> f32 {
        self.receive();
        // Half an install is worse than waiting a second.
        if matches!(self.page, Page::Working(..)) && ui.input(|i| i.viewport().close_requested()) {
            ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
        }
        let margin = Margin::symmetric(24, 14);
        Panel::top("head").frame(Frame::new().fill(PANEL).inner_margin(margin)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(Image::new(&self.logo).fit_to_exact_size(vec2(48.0, 48.0)));
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.add_space(3.0);
                    ui.heading(self.title());
                    ui.weak(format!("{APP_NAME} {VERSION} · files and tasks in one window"));
                });
            });
        });
        Panel::bottom("foot").frame(Frame::new().fill(PANEL).inner_margin(margin)).show(ui, |ui| {
            ui.set_min_height(32.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.buttons(ui));
        });
        CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(margin)).show(ui, |ui| {
            let r = ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.body(ui));
            r.content_size.y - r.inner_rect.height()
        })
        .inner
    }
}

impl eframe::App for Wizard {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_draws_and_the_first_fits() {
        let ctx = Context::default();
        apply(&ctx);
        let logo = ctx.load_texture("logo", ColorImage::example(), TextureOptions::LINEAR);
        let report = || Report { problems: vec!["p".into()], notes: vec!["n".into()] };
        for uninstall in [false, true] {
            let mut w = Wizard {
                uninstall,
                upgrade: false,
                exe: "x".into(),
                dir: r"C:\Users\Somebody With A Name\AppData\Local\Programs\Noctis".into(),
                want: Choices { default: false, win_e: false, start_menu: true, desktop: false },
                launch: true,
                remove_settings: false,
                page: Page::Ask,
                logo: logo.clone(),
                trouble: None,
            };
            let draw = |w: &mut Wizard| {
                let mut over = 0.0;
                for _ in 0..3 {
                    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(620.0, 540.0)));
                    let input = RawInput { screen_rect, ..Default::default() };
                    ctx.run_ui(input, |ui| over = w.show(ui)).textures_delta.clear();
                }
                over
            };
            assert!(draw(&mut w) <= 0.5, "the page needs scrolling by {}", draw(&mut w));
            for r in [
                Ok(report()),
                Err(Stopped::Failed("e".into())),
                Err(Stopped::Running { helper_only: true }),
                Err(Stopped::Running { helper_only: false }),
            ] {
                w.page = Page::Done(r);
                draw(&mut w);
            }
        }
    }
}

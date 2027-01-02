#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use creatora_codex_switch::{
    desktop,
    login::Login,
    updates::{self, Update},
    usage::{self, Snapshot, Window},
    vault::{self, Vault},
    Result,
};
use eframe::egui::{self, Color32, RichText};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use zeroize::Zeroize;

const USAGE_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

enum UpdateResult {
    Checked(Result<Option<Update>>),
    Downloaded(Result<PathBuf>),
}
struct App {
    home: Result<PathBuf>,
    vault: Option<Vault>,
    switch_rx: Option<Receiver<(Vault, Result<String>)>>,
    preferred_thread: String,
    force_close_stalled: bool,
    passphrase: String,
    confirm_passphrase: String,
    unlock_focus: bool,
    usage_results: HashMap<String, Result<Snapshot>>,
    usage_rx: Option<Receiver<(String, Result<Snapshot>)>>,
    last_usage_refresh: Option<Instant>,
    status: String,
    error: bool,
    name: String,
    binary: String,
    login: Option<Login>,
    login_output: String,
    active: Option<String>,
    live_label: String,
    rename: Option<(String, String)>,
    remove: Option<(String, String)>,
    update: Option<Update>,
    update_rx: Option<Receiver<UpdateResult>>,
    installer: Option<PathBuf>,
}
impl Default for App {
    fn default() -> Self {
        Self {
            home: vault::codex_home(),
            vault: None,
            switch_rx: None,
            preferred_thread: String::new(),
            force_close_stalled: cfg!(windows),
            passphrase: String::new(),
            confirm_passphrase: String::new(),
            unlock_focus: true,
            usage_results: HashMap::new(),
            usage_rx: None,
            last_usage_refresh: None,
            status: String::new(),
            error: false,
            name: String::new(),
            binary: String::new(),
            login: None,
            login_output: String::new(),
            active: None,
            live_label: String::new(),
            rename: None,
            remove: None,
            update: None,
            update_rx: None,
            installer: None,
        }
    }
}
impl App {
    fn message(&mut self, result: Result<()>, success: &str) {
        match result {
            Ok(()) => {
                self.error = false;
                self.status = success.into();
            }
            Err(error) => {
                self.error = true;
                self.status = error;
            }
        }
    }
    fn refresh(&mut self) {
        if let Some(vault) = &self.vault {
            match vault.live() {
                Ok(Some(identity)) => {
                    self.active = Some(identity.id);
                    self.live_label = if identity.email.is_empty() {
                        "ChatGPT login detected".into()
                    } else {
                        identity.email
                    };
                }
                Ok(None) => {
                    self.active = None;
                    self.live_label = "No file-backed login".into();
                }
                Err(error) => {
                    self.active = None;
                    self.live_label = error;
                }
            }
        }
        self.refresh_usage();
    }
    fn refresh_usage(&mut self) {
        // Dropping an old receiver cancels further work once the in-flight
        // request returns; results from an old vault cannot enter a new one.
        self.usage_rx = None;
        self.usage_results.clear();
        let Some(vault) = &self.vault else { return; };
        self.last_usage_refresh = Some(Instant::now());
        let credentials = vault.usage_credentials();
        if credentials.is_empty() { return; }
        let (sender, receiver) = mpsc::channel();
        self.usage_rx = Some(receiver);
        std::thread::spawn(move || {
            // Sequential requests avoid bursts and do not block the UI.
            for (id, credentials) in credentials {
                let result = credentials.and_then(usage::fetch);
                if sender.send((id, result)).is_err() { break; }
            }
        });
    }
    fn poll_usage(&mut self) {
        let Some(receiver) = &self.usage_rx else { return; };
        loop {
            match receiver.try_recv() {
                Ok((id, result)) => { self.usage_results.insert(id, result); }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.usage_rx = None;
                    self.last_usage_refresh = Some(Instant::now());
                    break;
                }
            }
        }
    }
    fn lock(&mut self) {
        self.vault = None;
        self.active = None;
        self.usage_rx = None;
        self.usage_results.clear();
        self.last_usage_refresh = None;
        self.unlock_focus = true;
        self.status.clear();
    }
    fn unlock(&mut self, create: bool) {
        if create && self.passphrase != self.confirm_passphrase {
            self.message(Err("Passphrases do not match.".into()), "");
            return;
        }
        let result = self
            .home
            .clone()
            .and_then(|home| Vault::unlock(home, &self.passphrase));
        self.passphrase.zeroize();
        self.confirm_passphrase.zeroize();
        match result {
            Ok(vault) => {
                self.vault = Some(vault);
                self.message(Ok(()), "Vault unlocked.");
                self.refresh();
            }
            Err(error) => {
                self.unlock_focus = true;
                self.message(Err(error), "");
            }
        }
    }
    fn unlock_form(&mut self, ui: &mut egui::Ui, create: bool) {
        let passphrase=ui.add(egui::TextEdit::singleline(&mut self.passphrase).password(true).hint_text("Passphrase").desired_width(f32::INFINITY));
        if self.unlock_focus { passphrase.request_focus(); self.unlock_focus=false; }
        let enter=ui.input(|input| input.key_pressed(egui::Key::Enter));
        let passphrase_enter=passphrase.lost_focus() && enter;
        let submit_enter=if create {
            let confirmation=ui.add(egui::TextEdit::singleline(&mut self.confirm_passphrase).password(true).hint_text("Confirm passphrase").desired_width(f32::INFINITY));
            if passphrase_enter { confirmation.request_focus(); }
            confirmation.lost_focus() && enter && !passphrase_enter
        } else { passphrase_enter };
        if ui.button(if create{"Create vault"}else{"Unlock"}).clicked() || submit_enter { self.unlock(create); }
    }
    fn poll_login(&mut self) {
        let Some(login) = &mut self.login else {
            return;
        };
        for line in login.lines() {
            if self.login_output.len() < 24000 {
                self.login_output.push_str(&line);
                self.login_output.push('\n');
            }
        }
        match login.poll() {
            Ok(None) => {}
            Ok(Some(raw)) => {
                self.login = None;
                let result = self.vault.as_mut().unwrap().accept_login(&self.name, raw);
                if result.is_ok() {
                    self.name.clear();
                }
                self.login_output.clear();
                self.message(
                    result,
                    "Account saved. A matching active login was renewed if necessary.",
                );
                self.refresh();
            }
            Err(error) => {
                self.login = None;
                self.login_output.clear();
                self.message(Err(error), "");
            }
        }
    }
    fn usage_bar(ui: &mut egui::Ui, label: &str, window: Option<&Window>, missing: &str, hint: &str) {
        let width = ui.available_width();
        if let Some(window) = window {
            let fill = if window.remaining <= 10.0 {
                Color32::from_rgb(157, 65, 65)
            } else if window.remaining <= 30.0 {
                Color32::from_rgb(155, 110, 39)
            } else {
                Color32::from_rgb(56, 117, 90)
            };
            ui.add(egui::ProgressBar::new(window.remaining / 100.0)
                .desired_width(width)
                .desired_height(17.0)
                .fill(fill)
                .text(format!("{label} · {:.0}% left", window.remaining)))
                .on_hover_text(window.reset_hint());
        } else {
            ui.add_sized([width, 17.0], egui::Label::new(RichText::new(format!("{label} · {missing}")).weak()).truncate())
                .on_hover_text(hint);
        }
    }
    fn account_usage(&self, ui: &mut egui::Ui, id: &str) {
        match self.usage_results.get(id) {
            Some(Ok(snapshot)) => {
                Self::usage_bar(ui, "5h", snapshot.five_hour.as_ref(), "—", "Five-hour limit not reported for this account.");
                Self::usage_bar(ui, "Weekly", snapshot.weekly.as_ref(), "—", "Weekly limit not reported for this account.");
            }
            Some(Err(error)) => {
                let short = if error.starts_with("Login required") { "Login required" } else { "Unavailable" };
                Self::usage_bar(ui, "5h", None, short, error);
                Self::usage_bar(ui, "Weekly", None, short, error);
            }
            None => {
                let status = if self.usage_rx.is_some() { "Checking…" } else { "—" };
                Self::usage_bar(ui, "5h", None, status, "Refresh to check the account's usage.");
                Self::usage_bar(ui, "Weekly", None, status, "Refresh to check the account's usage.");
            }
        }
    }
    fn account_card(&mut self, ui: &mut egui::Ui, id: &str, name: &str, email: &str) -> egui::Rect {
        let active = self.active.as_deref() == Some(id);
        let editable = self.login.is_none() && self.switch_rx.is_none();
        let card = egui::Frame::group(ui.style());
        let card = if active {
            card.stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(95, 155, 110)))
        } else {
            card
        };
        card.show(ui, |ui| {
            // Fill the complete column while keeping long labels inside the card.
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let badge_width = if active { 76.0 } else { 0.0 };
                let title_width = (ui.available_width() - badge_width).max(0.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(title_width, 19.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(name).strong().size(16.0)).truncate(),
                        )
                        .on_hover_text(name);
                    },
                );
                if active {
                    ui.colored_label(Color32::LIGHT_GREEN, "● ACTIVE");
                }
            });
            ui.add(
                egui::Label::new(RichText::new(if email.is_empty() { " " } else { email }).weak())
                    .truncate(),
            )
            .on_hover_text(email);
            self.account_usage(ui, id);
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.spacing_mut().button_padding.x = 7.0;
                if ui
                    .add_enabled(!active && editable, egui::Button::new("Switch"))
                    .clicked()
                {
                    self.start_switch(id.to_owned());
                }
                if ui
                    .add_enabled(editable, egui::Button::new("Rename"))
                    .clicked()
                {
                    self.rename = Some((id.to_owned(), name.to_owned()));
                }
                if ui
                    .add_enabled(editable, egui::Button::new("Remove"))
                    .clicked()
                {
                    self.remove = Some((id.to_owned(), name.to_owned()));
                }
            });
        })
        .response
        .rect
    }

    fn start_switch(&mut self, id: String) {
        if self.switch_rx.is_some() || self.login.is_some() {
            return;
        }
        if !self.preferred_thread.trim().is_empty()
            && desktop::thread_id(&self.preferred_thread).is_none()
        {
            self.message(
                Err("Enter a Codex thread UUID or copied thread link.".into()),
                "",
            );
            return;
        }
        let Some(mut vault) = self.vault.take() else {
            return;
        };
        let preferred = self.preferred_thread.clone();
        let allow_force = self.force_close_stalled;
        let (sender, receiver) = mpsc::channel();
        self.switch_rx = Some(receiver);
        self.usage_rx = None;
        self.usage_results.clear();
        self.rename = None;
        self.remove = None;
        self.message(
            Ok(()),
            "Closing Codex Desktop, switching the account and reopening…",
        );
        std::thread::spawn(move || {
            let result = desktop::switch_desktop(&mut vault, &id, &preferred, allow_force);
            let _ = sender.send((vault, result));
        });
    }
    fn poll_switch(&mut self) {
        let Some(receiver) = &self.switch_rx else {
            return;
        };
        match receiver.try_recv() {
            Ok((vault, result)) => {
                self.switch_rx = None;
                self.vault = Some(vault);
                match result {
                    Ok(message) => {
                        self.message(Ok(()), &message);
                        self.preferred_thread.clear();
                    }
                    Err(error) => self.message(Err(error), ""),
                }
                self.refresh();
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.switch_rx = None;
                self.message(Err("Switch worker stopped unexpectedly. Reopen Codex and unlock the vault again.".into()), "");
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
    fn update_check(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        self.message(Ok(()), "Checking signed release…");
        std::thread::spawn(move || {
            let _ = tx.send(UpdateResult::Checked(updates::check()));
        });
    }
    fn update_download(&mut self) {
        let Some(update) = self.update.clone() else {
            return;
        };
        let Some(vault) = &self.vault else { return };
        let dir = vault.root.join("updates");
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        self.message(Ok(()), "Downloading and verifying installer…");
        std::thread::spawn(move || {
            let _ = tx.send(UpdateResult::Downloaded(updates::download(&update, &dir)));
        });
    }
    fn poll_updates(&mut self) {
        let Some(rx) = &self.update_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.update_rx = None;
                match result {
                    UpdateResult::Checked(Ok(Some(update))) => {
                        self.status = format!("Version {} available.", update.version);
                        self.error = false;
                        self.update = Some(update);
                    }
                    UpdateResult::Checked(Ok(None)) => {
                        self.update = None;
                        self.message(Ok(()), "Already up to date.");
                    }
                    UpdateResult::Checked(Err(error)) | UpdateResult::Downloaded(Err(error)) => {
                        self.message(Err(error), "")
                    }
                    UpdateResult::Downloaded(Ok(path)) => {
                        self.installer = Some(path);
                        self.message(Ok(()), "Installer verified. Open it to install the update.");
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.update_rx = None;
                self.message(Err("Update worker stopped.".into()), "");
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_switch();
        self.poll_login();
        self.poll_updates();
        self.poll_usage();
        if self.switch_rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(150));
            if ctx.input(|input| input.viewport().close_requested()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.heading("Switching Codex account");
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Closing Codex Desktop, switching login and reopening…");
                });
                ui.weak("Keep this window open until the operation finishes.");
            });
            return;
        }
        // Recheck quotas periodically only while unlocked and idle. The
        // existing repaint timer handles worker progress without blocking egui.
        if self.vault.is_some() && self.login.is_none() && self.usage_rx.is_none() {
            if let Some(last) = self.last_usage_refresh {
                if last.elapsed() >= USAGE_REFRESH_INTERVAL {
                    self.refresh();
                } else {
                    ctx.request_repaint_after(USAGE_REFRESH_INTERVAL.saturating_sub(last.elapsed()));
                }
            }
        }
        if self.login.is_some() || self.update_rx.is_some() || self.usage_rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        egui::CentralPanel::default().show(ctx,|ui|{
            egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(10.0);
            ui.horizontal(|ui|{
                ui.label(RichText::new("C").size(23.0).strong().color(Color32::from_rgb(188,126,255)));
                ui.label(RichText::new("CREATORA").size(13.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{ui.weak(format!("v{}",env!("CARGO_PKG_VERSION")));});
            });
            ui.separator();ui.add_space(10.0);
            ui.label(RichText::new("Codex Switch").size(27.0).strong());
            if self.vault.is_none(){
                if let Err(error)=&self.home{ui.colored_label(Color32::LIGHT_RED,error);return;}
                let create=!Vault::exists(self.home.as_ref().unwrap());
                ui.add_space(12.0);ui.heading(if create{"Create encrypted vault"}else{"Unlock vault"});
                ui.label(if create{"Choose a local passphrase (at least 12 characters). It cannot be recovered."}else{"Enter your local vault passphrase."});
                self.unlock_form(ui, create);
            }else{
                ui.horizontal(|ui|{
                    ui.weak("Current login");ui.label(RichText::new(&self.live_label).strong());
                });
                ui.horizontal(|ui|{
                    if ui.add_enabled(self.usage_rx.is_none(),egui::Button::new("Refresh")).on_hover_text("Refresh current login and usage limits for saved accounts.").clicked(){self.refresh();}
                    if self.usage_rx.is_some(){ui.spinner();}
                    if ui.add_enabled(self.login.is_none(),egui::Button::new("Lock vault")).clicked(){self.lock();}
                });
                if self.vault.is_none(){return;}
                ui.add_space(10.0);
                let profiles:Vec<_>=self.vault.as_ref().unwrap().profiles().iter().map(|p|(p.id.clone(),p.name.clone(),p.email.clone())).collect();
                ui.heading(format!("Accounts ({})",profiles.len()));
                egui::ScrollArea::vertical().max_height(240.0).show(ui,|ui|{
                    if profiles.is_empty(){ui.weak("Save your current login or add an account below.");}
                    let columns = if ui.available_width() >= 410.0 { 2 } else { 1 };
                    for row in profiles.chunks(columns) {
                        ui.columns(columns, |cells| {
                            for (index, (id, name, email)) in row.iter().enumerate() {
                                self.account_card(&mut cells[index], id, name, email);
                            }
                        });
                        ui.add_space(7.0);
                    }
                });
                if self.switch_rx.is_some() { return; }
                ui.checkbox(&mut self.force_close_stalled, "Automatically terminate stalled desktop processes")
                    .on_hover_text("If normal shutdown fails, terminate only verified Codex Desktop processes. Enabled by default on Windows, like a normal account-switch restart. Active work can be interrupted. The Windows sandbox service is never stopped.");
                ui.collapsing("Chat to reopen (optional)", |ui| {
                    ui.weak("Automatically reopens the most recently active local chat. Paste the copied Codex thread link here to select an exact chat.");
                    ui.add(egui::TextEdit::singleline(&mut self.preferred_thread).hint_text("codex://threads/…").desired_width(f32::INFINITY));
                });
                ui.separator();ui.heading("Add account");
                ui.add_enabled_ui(self.login.is_none(),|ui|{
                    ui.add(egui::TextEdit::singleline(&mut self.name).hint_text("Account name").desired_width(f32::INFINITY));
                    ui.horizontal(|ui|{
                        if ui.button("Save current login").clicked(){
                            let result=self.vault.as_mut().unwrap().save_current(&self.name);
                            if result.is_ok(){self.name.clear();}
                            self.message(result,"Current login saved.");self.refresh();
                        }
                        let browser_login=ui.button("Browser login").clicked();
                        let device_login=ui.button("Device login").clicked();
                        if browser_login || device_login{
                            if self.name.trim().is_empty(){self.message(Err("Enter an account name first.".into()),"");}
                            else if let Err(error)=vault::ensure_stopped(){self.message(Err(error),"");}
                            else{let result=Login::start(&self.vault.as_ref().unwrap().root,&self.binary,device_login);match result{Ok(login)=>{self.login=Some(login);self.login_output.clear();self.message(Ok(()),"Complete the official Codex login in your browser.");},Err(error)=>self.message(Err(error),"")}}
                        }
                    });
                    ui.collapsing("Codex CLI path (optional)",|ui|{ui.add(egui::TextEdit::singleline(&mut self.binary).hint_text("Default: codex on PATH").desired_width(f32::INFINITY));});
                });
                if self.login.is_some(){
                    ui.label("Follow the official Codex login instructions below. Do not share one-time codes.");
                    if ui.button("Open OpenAI device login").clicked(){let _=open::that("https://auth.openai.com/codex/device");}
                    egui::ScrollArea::vertical().max_height(120.0).show(ui,|ui|{ui.add(egui::TextEdit::multiline(&mut self.login_output).desired_width(f32::INFINITY).interactive(false));});
                    if ui.button("Cancel login").clicked(){self.login=None;self.login_output.clear();self.message(Ok(()),"Login cancelled.");}
                }
                ui.separator();ui.horizontal(|ui|{
                    if ui.add_enabled(self.update_rx.is_none()&&updates::configured(),egui::Button::new("Check updates")).clicked(){self.update_check();}
                    if !updates::configured(){ui.weak("Updates not configured");}
                    if self.update.is_some()&&self.installer.is_none()&&ui.add_enabled(self.update_rx.is_none(),egui::Button::new("Download update")).clicked(){self.update_download();}
                });
                if let Some(path)=&self.installer{
                    ui.label(path.display().to_string());
                    if ui.button(if cfg!(target_os="linux"){"Open installer folder"}else{"Open verified installer"}).clicked(){
                        let target=if cfg!(target_os="linux"){path.parent().unwrap_or(path)}else{path.as_path()};
                        match open::that(target){Ok(())=>{if cfg!(target_os="windows"){ctx.send_viewport_cmd(egui::ViewportCommand::Close);}},Err(error)=>self.message(Err(error.to_string()),"")}
                    }
                }
            }
            if !self.status.is_empty(){ui.add_space(10.0);ui.colored_label(if self.error{Color32::LIGHT_RED}else{Color32::LIGHT_GREEN},&self.status);}
            });
        });
        if let Some((id, mut name)) = self.rename.take() {
            let mut keep = true;
            let mut save = false;
            egui::Window::new("Rename account")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.text_edit_singleline(&mut name);
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            save = true;
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
            if save {
                if let Some(vault) = &mut self.vault {
                    let result = vault.rename(&id, &name);
                    self.message(result, "Account renamed.");
                }
            }
            if keep {
                self.rename = Some((id, name));
            }
        }
        if let Some((id, name)) = self.remove.take() {
            let mut keep = true;
            let mut remove = false;
            egui::Window::new("Remove saved account?")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Remove {name} from the vault? This does not log Codex out."
                    ));
                    ui.horizontal(|ui| {
                        if ui.button("Remove").clicked() {
                            remove = true;
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
            if remove {
                if let Some(vault) = &mut self.vault {
                    let result = vault.remove(&id);
                    self.message(result, "Saved account removed.");
                    self.refresh();
                }
            }
            if keep {
                self.remove = Some((id, name));
            }
        }
    }
}
fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../packaging/icons/app.png"))
                .expect("embedded application icon must be valid"))
            .with_inner_size([500.0, 720.0])
            .with_min_inner_size([430.0, 600.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Creatora Codex Switch",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            let mut style = (*cc.egui_ctx.style()).clone();
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(10.0, 6.0);
            cc.egui_ctx.set_style(style);
            Ok(Box::new(App::default()))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enter_unlocks_existing_vault() {
        let home = tempfile::tempdir().unwrap();
        let password = "test-passphrase-123";
        drop(Vault::unlock(home.path().to_owned(), password).unwrap());
        let mut app = App::default();
        app.home = Ok(home.path().to_owned());
        app.passphrase = password.into();
        let ctx = egui::Context::default();
        let draw = |ctx: &egui::Context, app: &mut App| {
            egui::CentralPanel::default().show(ctx, |ui| app.unlock_form(ui, false));
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| draw(ctx, &mut app));
        let _ = ctx.run(egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        }, |ctx| draw(ctx, &mut app));
        assert!(app.vault.is_some(), "Enter did not unlock the vault");
        assert!(app.passphrase.is_empty());
    }
    #[test]
    fn account_cards_fit_two_columns_at_default_width() {
        let ctx = egui::Context::default();
        let mut style = (*ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        ctx.set_style(style);
        let mut app = App::default();
        app.active = Some("personal".into());
        app.usage_results.insert("work".into(), Ok(Snapshot {
            five_hour: Some(Window { remaining: 90.0, reset_at: None }),
            weekly: Some(Window { remaining: 45.0, reset_at: None }),
        }));
        app.usage_results.insert("personal".into(), Err("Login required; sign in again.".into()));
        let mut cards = Vec::new();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 720.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let right = ui.max_rect().right();
                    ui.columns(2, |cells| {
                        cards.push(app.account_card(
                            &mut cells[0],
                            "work",
                            "Work",
                            "test@example.invalid",
                        ));
                        cards.push(app.account_card(
                            &mut cells[1],
                            "personal",
                            "A very long personal account name that needs truncation",
                            "a-very-long-email-address@example.invalid",
                        ));
                    });
                    assert!(
                        cards[0].max.x <= cards[1].min.x,
                        "cards overlap: {:?}",
                        cards
                    );
                    assert!(cards[1].max.x <= right + 1.0, "cards overflow: {:?}", cards);
                    assert!(
                        (cards[0].width() - cards[1].width()).abs() <= 2.0,
                        "cards are not aligned: {:?}",
                        cards
                    );
                });
            },
        );
        assert_eq!(cards.len(), 2);
    }
}

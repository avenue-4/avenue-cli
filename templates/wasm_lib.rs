//! @@name@@: a starting point. On `enabled` it registers a panel, a HUD line, a toolbar button, a key binding and
//! a cheat; the panel's slider writes the `speed` setting; a middle drag orbits the free camera with the cursor
//! captured.

use avenue_mod_api::{
    CameraCommand, CameraMode, CheatCodeEvent, CheatCommand, Command, EventAction, Hook, Hooks, HudAnchor, HudSpec,
    KeybindingSpec, MouseAction, MouseButton, MouseInputEvent, PanelSpec, Registrar, SettingValue, SimHost, TabSpec,
    ToolbarButtonSpec, UiActionEvent, UiCommand, UiWidget,
};

#[derive(Default)]
struct Mod;

impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar) {
        for hook in [Hook::Enabled, Hook::UiAction, Hook::MouseInput, Hook::CheatCode] {
            r.subscribe(hook);
        }
    }

    fn enabled(&self, host: &mut dyn SimHost) {
        host.command(Command::Ui(UiCommand::RegisterPanel(PanelSpec {
            id: "main".into(),
            title: "@@name@@".into(),
            tabs: vec![TabSpec {
                id: "general".into(),
                title: "General".into(),
                widgets: vec![
                    UiWidget::Label { id: "hello".into(), text: "Hello from @@name@@".into() },
                    UiWidget::Slider {
                        id: "speed".into(),
                        label: "Speed".into(),
                        min: 0.25,
                        max: 4.0,
                        step: 0.25,
                        value: 1.0,
                    },
                    UiWidget::Button { id: "free_camera".into(), label: "Free camera".into() },
                ],
            }],
            width: 280,
            height: 160,
            open: false,
        })));
        host.command(Command::Ui(UiCommand::RegisterHud(HudSpec {
            id: "hud".into(),
            anchor: HudAnchor::TopRight,
            widgets: vec![UiWidget::Label { id: "status".into(), text: "@@name@@".into() }],
        })));
        host.command(Command::Ui(UiCommand::RegisterToolbarButton(ToolbarButtonSpec {
            id: "toggle".into(),
            label: "@@name@@".into(),
            tooltip: "Open the @@name@@ panel".into(),
            icon_tgi: None,
        })));
        host.command(Command::Ui(UiCommand::RegisterKeybinding(KeybindingSpec {
            id: "toggle_key".into(),
            key: u32::from(b'M'),
            modifiers: 0b0010,
            label: "Open @@name@@".into(),
        })));
        host.command(Command::Cheat(CheatCommand::Register { code: "@@id@@".into(), help: "Says hello".into() }));
    }

    fn ui_action(&self, host: &mut dyn SimHost, e: &mut UiActionEvent) {
        match (e.id.as_str(), &e.value) {
            ("toggle" | "toggle_key", _) => {
                host.command(Command::Ui(UiCommand::SetPanelOpen { id: "main".into(), open: true }));
            }
            ("main/speed", Some(SettingValue::Float(speed))) => {
                let value = SettingValue::Float(*speed);
                host.command(Command::Ui(UiCommand::SetSetting { key: "speed".into(), value }));
            }
            ("main/free_camera", _) => host.command(Command::Camera(CameraCommand::SetMode(CameraMode::Free))),
            _ => {}
        }
    }

    fn mouse_input(&self, host: &mut dyn SimHost, e: &mut MouseInputEvent) -> EventAction {
        if e.button != Some(MouseButton::Middle) {
            return EventAction::Pass;
        }
        match e.action {
            MouseAction::Down => host.command(Command::Camera(CameraCommand::SetCursorCapture(true))),
            MouseAction::Up => host.command(Command::Camera(CameraCommand::SetCursorCapture(false))),
            MouseAction::Move => {
                if let Some(mut pose) = host.camera_pose() {
                    pose.yaw += e.dx * 0.01;
                    pose.pitch += e.dy * 0.01;
                    host.command(Command::Camera(CameraCommand::SetPose(pose)));
                }
            }
            MouseAction::Wheel => return EventAction::Pass,
        }
        EventAction::Consume
    }

    fn cheat_code(&self, host: &mut dyn SimHost, e: &mut CheatCodeEvent) {
        let text = format!("Hello! ({})", e.args);
        host.command(Command::Ui(UiCommand::ShowToast { text, seconds: 2.0 }));
    }
}

avenue_mod_api::export!(Mod);

#[cfg(test)]
mod tests {
    use super::*;
    use avenue_mod_api::Scope;
    use avenue_mod_api::testing::{TestHost, TestRegistrar};

    #[test]
    fn subscribes_to_what_it_handles() {
        let registrar = TestRegistrar::of(&Mod);
        for hook in [Hook::Enabled, Hook::UiAction, Hook::MouseInput, Hook::CheatCode] {
            assert!(registrar.subscribed(hook), "{hook:?}");
        }
    }

    #[test]
    fn enabled_registers_its_ui_and_cheat() {
        let mut host = TestHost::new();
        Mod.enabled(&mut host);
        let commands = host.commands();
        assert!(commands.iter().any(|c| matches!(c, Command::Ui(UiCommand::RegisterPanel(p)) if p.id == "main")));
        assert!(commands.iter().any(|c| matches!(c, Command::Ui(UiCommand::RegisterHud(_)))));
        assert!(
            commands
                .iter()
                .any(|c| matches!(c, Command::Cheat(CheatCommand::Register { code, .. }) if code == "@@id@@"))
        );
    }

    #[test]
    fn the_speed_slider_writes_the_setting() {
        let mut host = TestHost::new();
        let value = Some(SettingValue::Float(2.0));
        let mut e = UiActionEvent { action: 0, id: "main/speed".into(), value, scope: Scope::City };
        Mod.ui_action(&mut host, &mut e);
        assert_eq!(host.setting_updates(), [("speed".to_owned(), SettingValue::Float(2.0))]);
    }

    #[test]
    fn the_cheat_shows_a_toast() {
        let mut host = TestHost::new();
        Mod.cheat_code(&mut host, &mut CheatCodeEvent { code: "@@id@@".into(), args: "you".into() });
        let toast = UiCommand::ShowToast { text: "Hello! (you)".into(), seconds: 2.0 };
        assert_eq!(host.commands(), [Command::Ui(toast)]);
    }
}

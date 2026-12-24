mod settings;
mod settings_store;

use daw_control::{
    Action, ActionSpec, ComponentDescription, ControlError, ControlGraph, Controllable,
};
use iced::widget::{
    button, center, center_x, column, container, mouse_area, opaque, row, rule, stack, text,
};
use iced::{window, Color, Element, Length, Padding, Subscription, Task, Theme};
use serde_json::{json, Value};

use settings::{SettingsMessage, SettingsState, SettingsTab};

fn main() -> iced::Result {
    iced::application(App::default, App::update, App::view)
        .title("daw")
        .theme(Theme::Dark)
        .subscription(App::subscription)
        .centered()
        .run()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuKind {
    File,
    Settings,
}

#[derive(Default)]
struct App {
    open_menu: Option<MenuKind>,
    active_settings: Option<SettingsTab>,
    settings_state: SettingsState,
}

#[derive(Debug, Clone)]
enum Message {
    ToggleMenu(MenuKind),
    DismissMenu,
    OpenProject,
    SaveProject,
    OpenSettings(SettingsTab),
    Settings(SettingsMessage),
}

impl App {
    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ToggleMenu(menu) => {
                self.open_menu = if self.open_menu == Some(menu) {
                    None
                } else {
                    Some(menu)
                };
                Task::none()
            }
            Message::DismissMenu => {
                self.open_menu = None;
                Task::none()
            }
            Message::OpenProject => {
                self.open_menu = None;
                Task::none()
            }
            Message::SaveProject => {
                self.open_menu = None;
                Task::none()
            }
            Message::OpenSettings(tab) => {
                self.open_menu = None;
                self.active_settings = Some(tab);
                self.settings_state.on_open(tab);
                Task::none()
            }
            Message::Settings(msg) => match msg {
                SettingsMessage::Save => {
                    let task = self
                        .settings_state
                        .update(SettingsMessage::Save)
                        .map(Message::Settings);
                    self.active_settings = None;
                    task
                }
                SettingsMessage::Cancel | SettingsMessage::Close => {
                    self.active_settings = None;
                    self.settings_state.on_close();
                    Task::none()
                }
                other => self.settings_state.update(other).map(Message::Settings),
            },
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        if self.active_settings.is_some() {
            window::frames().map(|_| Message::Settings(SettingsMessage::MeterTick))
        } else {
            Subscription::none()
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let file_btn = button(center_x(text("File").size(14)))
            .width(Length::Fixed(52.0))
            .style(if self.open_menu == Some(MenuKind::File) {
                button::primary
            } else {
                button::subtle
            })
            .padding([4, 8])
            .on_press(Message::ToggleMenu(MenuKind::File));

        let settings_btn = button(text("Settings").size(14))
            .style(if self.open_menu == Some(MenuKind::Settings) {
                button::primary
            } else {
                button::subtle
            })
            .padding([4, 12])
            .on_press(Message::ToggleMenu(MenuKind::Settings));

        let menu_bar = container(row![file_btn, settings_btn].spacing(4))
            .width(Length::Fill)
            .padding([4, 8])
            .style(container::bordered_box);

        let workspace = center(text("daw — ready").size(24));

        let base = column![menu_bar, rule::horizontal(1), workspace]
            .width(Length::Fill)
            .height(Length::Fill);

        let mut layers = stack![base];

        if let Some(tab) = self.active_settings {
            let backdrop = mouse_area(
                container(center(opaque(
                    self.settings_state.view(tab).map(Message::Settings),
                )))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.55).into()),
                    ..Default::default()
                }),
            )
            .on_press(Message::Settings(SettingsMessage::Close));

            layers = layers.push(backdrop);
        }

        if let Some(menu) = self.open_menu {
            let (left_offset, items) = match menu {
                MenuKind::File => (
                    8.0,
                    column![
                        menu_item("Open Project", Message::OpenProject),
                        menu_item("Save Project", Message::SaveProject),
                    ]
                    .spacing(2)
                    .padding(4),
                ),
                MenuKind::Settings => (
                    64.0,
                    column![
                        menu_item("Audio", Message::OpenSettings(SettingsTab::Audio)),
                        menu_item("MIDI", Message::OpenSettings(SettingsTab::Midi)),
                    ]
                    .spacing(2)
                    .padding(4),
                ),
            };

            let dropdown = container(items)
                .width(Length::Fixed(160.0))
                .style(container::bordered_box);

            let dropdown_overlay = mouse_area(
                container(opaque(dropdown))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(Padding {
                        top: 38.0,
                        left: left_offset,
                        right: 0.0,
                        bottom: 0.0,
                    }),
            )
            .on_press(Message::DismissMenu);

            layers = layers.push(dropdown_overlay);
        }

        layers.into()
    }
}

fn menu_item<'a>(label: &'a str, msg: Message) -> Element<'a, Message> {
    button(text(label).size(14))
        .width(Length::Fill)
        .style(button::subtle)
        .padding([6, 14])
        .on_press(msg)
        .into()
}

impl Controllable for App {
    type Event = Message;

    fn describe(&self) -> ComponentDescription {
        ComponentDescription::new(
            "Top-level DAW application window and menu actions",
            vec![
                ActionSpec::new("app.settings.open_audio", "Open the Audio Settings modal"),
                ActionSpec::new("app.settings.open_midi", "Open the MIDI Settings modal"),
                ActionSpec::new(
                    "app.settings.close",
                    "Close the active Settings modal (discards unsaved changes)",
                ),
            ],
        )
    }

    fn state(&self) -> Value {
        json!({
            "file_menu_open": self.open_menu == Some(MenuKind::File),
            "settings_menu_open": self.open_menu == Some(MenuKind::Settings),
            "active_settings": match self.active_settings {
                Some(SettingsTab::Audio) => json!("audio"),
                Some(SettingsTab::Midi) => json!("midi"),
                None => Value::Null,
            },
        })
    }

    fn parse_action(&self, action: Action) -> Result<Self::Event, ControlError> {
        match action.id.0.as_str() {
            "app.settings.open_audio" => Ok(Message::OpenSettings(SettingsTab::Audio)),
            "app.settings.open_midi" => Ok(Message::OpenSettings(SettingsTab::Midi)),
            "app.settings.close" => Ok(Message::Settings(SettingsMessage::Close)),
            _ => Err(ControlError::UnknownAction(action.id)),
        }
    }
}

impl App {
    #[allow(dead_code)]
    fn build_control_graph(&self) -> Result<ControlGraph<App, Message>, ControlError> {
        let mut graph = ControlGraph::new();
        graph.add_node("app", self, |app| Some(app), |msg| msg)?;
        graph.add_node(
            "settings",
            &self.settings_state,
            |app| Some(&app.settings_state),
            Message::Settings,
        )?;
        graph.connect("app", "settings")?;
        Ok(graph)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_control::NodeId;

    #[test]
    fn control_graph_discovers_and_drives_settings_state() {
        let mut app = App::default();
        let graph = app.build_control_graph().expect("graph build failed");

        let discovered = graph
            .discover(&NodeId::from("app"), 1)
            .expect("discover failed");
        assert_eq!(discovered.len(), 2);
        assert_eq!(discovered[0].id, NodeId::from("app"));
        assert_eq!(discovered[0].links, vec![NodeId::from("settings")]);
        assert_eq!(discovered[1].id, NodeId::from("settings"));

        // Open Audio Settings through the control graph -> produces native iced Message
        let open_msg = graph
            .parse_action(&app, Action::empty("app.settings.open_audio"))
            .expect("open_audio parse failed");
        let _ = app.update(open_msg);

        let app_state = graph.state(&app, &NodeId::from("app")).unwrap();
        assert_eq!(app_state["active_settings"], "audio");

        // Close Settings cleanly so live monitoring releases hardware before test exits
        let close_msg = graph
            .parse_action(&app, Action::empty("app.settings.close"))
            .expect("close parse failed");
        let _ = app.update(close_msg);

        let app_state = graph.state(&app, &NodeId::from("app")).unwrap();
        assert_eq!(app_state["active_settings"], Value::Null);
    }
}

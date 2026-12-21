mod settings;

use iced::widget::{
    button, center, center_x, column, container, mouse_area, opaque, row, rule, stack, text,
};
use iced::{window, Color, Element, Length, Padding, Subscription, Task, Theme};

use settings::{SettingsMessage, SettingsState};

fn main() -> iced::Result {
    iced::application(App::default, App::update, App::view)
        .title("daw")
        .theme(Theme::Dark)
        .subscription(App::subscription)
        .centered()
        .run()
}

#[derive(Default)]
struct App {
    file_menu_open: bool,
    settings_open: bool,
    settings_state: SettingsState,
}

#[derive(Debug, Clone)]
enum Message {
    ToggleFileMenu,
    DismissFileMenu,
    OpenProject,
    SaveProject,
    OpenSettings,
    Settings(SettingsMessage),
}

impl App {
    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ToggleFileMenu => {
                self.file_menu_open = !self.file_menu_open;
                Task::none()
            }
            Message::DismissFileMenu => {
                self.file_menu_open = false;
                Task::none()
            }
            Message::OpenProject => {
                self.file_menu_open = false;
                Task::none()
            }
            Message::SaveProject => {
                self.file_menu_open = false;
                Task::none()
            }
            Message::OpenSettings => {
                self.file_menu_open = false;
                self.settings_open = true;
                self.settings_state.on_open();
                Task::none()
            }
            Message::Settings(msg) => match msg {
                SettingsMessage::Close => {
                    self.settings_open = false;
                    self.settings_state.on_close();
                    Task::none()
                }
                other => self.settings_state.update(other).map(Message::Settings),
            },
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        if self.settings_open {
            window::frames().map(|_| Message::Settings(SettingsMessage::MeterTick))
        } else {
            Subscription::none()
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let file_btn = button(center_x(text("File").size(14)))
            .width(Length::Fixed(52.0))
            .style(if self.file_menu_open {
                button::primary
            } else {
                button::subtle
            })
            .padding([4, 8])
            .on_press(Message::ToggleFileMenu);

        let settings_btn = button(text("Settings").size(14))
            .style(if self.settings_open {
                button::primary
            } else {
                button::subtle
            })
            .padding([4, 12])
            .on_press(Message::OpenSettings);

        let menu_bar = container(row![file_btn, settings_btn].spacing(4))
            .width(Length::Fill)
            .padding([4, 8])
            .style(container::bordered_box);

        let workspace = center(text("daw — ready").size(24));

        let base = column![menu_bar, rule::horizontal(1), workspace]
            .width(Length::Fill)
            .height(Length::Fill);

        let mut layers = stack![base];

        if self.settings_open {
            let backdrop = mouse_area(
                container(center(opaque(
                    self.settings_state.view().map(Message::Settings),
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

        if self.file_menu_open {
            let dropdown = container(
                column![
                    menu_item("Open Project", Message::OpenProject),
                    menu_item("Save Project", Message::SaveProject),
                ]
                .spacing(2)
                .padding(4),
            )
            .width(Length::Fixed(160.0))
            .style(container::bordered_box);

            let dropdown_overlay = mouse_area(
                container(opaque(dropdown))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(Padding {
                        top: 38.0,
                        left: 8.0,
                        right: 0.0,
                        bottom: 0.0,
                    }),
            )
            .on_press(Message::DismissFileMenu);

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

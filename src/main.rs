#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod settings;
mod settings_store;

use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use daw_control::{
    Action, ActionSpec, ComponentDescription, ControlError, ControlGraph, ControlRequest,
    ControlResponse, Controllable, IpcServerHandle,
};
use iced::widget::{
    button, center, center_x, column, container, mouse_area, opaque, row, rule, stack, text,
};
use iced::{window, Color, Element, Length, Padding, Subscription, Task, Theme};
use serde_json::{json, Value};

use settings::{SettingsMessage, SettingsState, SettingsTab};

fn main() -> iced::Result {
    iced::application(App::new, App::update, App::view)
        .title("daw")
        .theme(Theme::Dark)
        .subscription(App::subscription)
        .centered()
        .run()
}

/// Lightweight wake-up handle so non-GUI threads (CLI/IPC, timers) can ask `iced`
/// to re-render after mutating the shared `AppState` directly.
#[derive(Clone)]
struct RepaintSignal {
    sender: Arc<Mutex<Option<iced::futures::channel::mpsc::Sender<()>>>>,
}

impl Hash for RepaintSignal {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.sender).hash(state);
    }
}

impl RepaintSignal {
    fn new() -> Self {
        Self {
            sender: Arc::new(Mutex::new(None)),
        }
    }

    fn notify(&self) {
        if let Ok(mut guard) = self.sender.lock() {
            if let Some(tx) = guard.as_mut() {
                let _ = tx.try_send(());
            }
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::run_with(self.clone(), |signal| {
            let slot = Arc::clone(&signal.sender);
            iced::stream::channel(4, async move |tx| {
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(tx);
                }
                std::future::pending::<()>().await;
            })
        })
        .map(|()| Message::Repaint)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuKind {
    File,
    Settings,
}

/// Shared application state owned behind `Arc<Mutex<AppState>>` and accessed directly
/// by both the `iced` UI and the `ControlGraph` / IPC server.
#[derive(Default)]
struct AppState {
    open_menu: Option<MenuKind>,
    active_settings: Option<SettingsTab>,
    settings_state: SettingsState,
}

#[derive(Debug, Clone)]
enum Message {
    Repaint,
    ToggleMenu(MenuKind),
    DismissMenu,
    OpenProject,
    SaveProject,
    OpenSettings(SettingsTab),
    Settings(SettingsMessage),
}

impl AppState {
    /// Applies `message` synchronously to shared state.
    /// Returns `Some((generation, delay_ms))` when a test tone timer should be scheduled.
    fn apply(&mut self, message: Message) -> Option<(u64, u64)> {
        match message {
            Message::Repaint => None,
            Message::ToggleMenu(menu) => {
                self.open_menu = if self.open_menu == Some(menu) {
                    None
                } else {
                    Some(menu)
                };
                None
            }
            Message::DismissMenu => {
                self.open_menu = None;
                None
            }
            Message::OpenProject => {
                self.open_menu = None;
                None
            }
            Message::SaveProject => {
                self.open_menu = None;
                None
            }
            Message::OpenSettings(tab) => {
                self.open_menu = None;
                self.active_settings = Some(tab);
                self.settings_state.on_open(tab);
                None
            }
            Message::Settings(msg) => match msg {
                SettingsMessage::Save => {
                    let timer = self.settings_state.apply(SettingsMessage::Save);
                    self.active_settings = None;
                    timer
                }
                SettingsMessage::Cancel | SettingsMessage::Close => {
                    self.active_settings = None;
                    self.settings_state.on_close();
                    None
                }
                other => self.settings_state.apply(other),
            },
        }
    }

    fn build_control_graph(&self) -> Result<ControlGraph<AppState, Message>, ControlError> {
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

fn spawn_test_tone_timer(
    state: Arc<Mutex<AppState>>,
    repaint: RepaintSignal,
    generation: u64,
    delay_ms: u64,
) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(delay_ms));
        if let Ok(mut guard) = state.lock() {
            guard.apply(Message::Settings(SettingsMessage::TestToneFinished(
                generation,
            )));
        }
        repaint.notify();
    });
}

fn apply_shared(state: &Arc<Mutex<AppState>>, repaint: &RepaintSignal, message: Message) {
    let timer = {
        let mut guard = state.lock().expect("app state lock poisoned");
        guard.apply(message)
    };
    if let Some((gen, delay_ms)) = timer {
        spawn_test_tone_timer(Arc::clone(state), repaint.clone(), gen, delay_ms);
    }
}

fn handle_control_request(
    state: &Arc<Mutex<AppState>>,
    graph: &ControlGraph<AppState, Message>,
    repaint: &RepaintSignal,
    req: ControlRequest,
) -> ControlResponse {
    match req {
        ControlRequest::Discover { start, max_depth } => match graph.discover(&start, max_depth) {
            Ok(nodes) => ControlResponse::Nodes { nodes },
            Err(error) => ControlResponse::Error { error },
        },
        ControlRequest::Describe { node } => match graph.describe(&node) {
            Ok(node) => ControlResponse::Node { node },
            Err(error) => ControlResponse::Error { error },
        },
        ControlRequest::Search { query } => ControlResponse::Actions {
            actions: graph.search(&query),
        },
        ControlRequest::GetState { node } => {
            let guard = state.lock().expect("app state lock poisoned");
            match graph.state(&guard, &node) {
                Ok(value) => ControlResponse::State { node, state: value },
                Err(error) => ControlResponse::Error { error },
            }
        }
        ControlRequest::Execute(action) => {
            let action_id = action.id.clone();
            let owner = graph.owner_of(&action_id).cloned();

            let (result, timer) = {
                let mut guard = state.lock().expect("app state lock poisoned");
                match graph.parse_action(&guard, action) {
                    Ok(msg) => {
                        let timer = guard.apply(msg);
                        let updated_state = owner
                            .as_ref()
                            .and_then(|node_id| graph.state(&guard, node_id).ok())
                            .unwrap_or(Value::Null);
                        (
                            ControlResponse::Executed {
                                id: action_id,
                                state: updated_state,
                            },
                            timer,
                        )
                    }
                    Err(error) => (ControlResponse::Error { error }, None),
                }
            };

            if let Some((gen, delay_ms)) = timer {
                spawn_test_tone_timer(Arc::clone(state), repaint.clone(), gen, delay_ms);
            }
            if matches!(result, ControlResponse::Executed { .. }) {
                repaint.notify();
            }
            result
        }
    }
}

struct App {
    state: Arc<Mutex<AppState>>,
    repaint: RepaintSignal,
    _ipc: Option<IpcServerHandle>,
}

impl App {
    fn new() -> Self {
        let state = Arc::new(Mutex::new(AppState::default()));
        let repaint = RepaintSignal::new();

        let graph = {
            let guard = state.lock().expect("app state lock poisoned");
            Arc::new(
                guard
                    .build_control_graph()
                    .expect("failed to build DAW control graph"),
            )
        };

        let state_ipc = Arc::clone(&state);
        let graph_ipc = Arc::clone(&graph);
        let repaint_ipc = repaint.clone();
        let ipc = match IpcServerHandle::start(move |req| {
            handle_control_request(&state_ipc, &graph_ipc, &repaint_ipc, req)
        }) {
            Ok(handle) => Some(handle),
            Err(err) => {
                eprintln!("IPC control server disabled: {}", err);
                None
            }
        };

        Self {
            state,
            repaint,
            _ipc: ipc,
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        if matches!(message, Message::Repaint) {
            return Task::none();
        }
        apply_shared(&self.state, &self.repaint, message);
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let settings_open = self
            .state
            .lock()
            .map(|guard| guard.active_settings.is_some())
            .unwrap_or(false);

        let repaint_sub = self.repaint.subscription();
        if settings_open {
            Subscription::batch([
                repaint_sub,
                window::frames().map(|_| Message::Settings(SettingsMessage::MeterTick)),
            ])
        } else {
            repaint_sub
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let guard = self.state.lock().expect("app state lock poisoned");

        let file_btn = button(center_x(text("File").size(14)))
            .width(Length::Fixed(52.0))
            .style(if guard.open_menu == Some(MenuKind::File) {
                button::primary
            } else {
                button::subtle
            })
            .padding([4, 8])
            .on_press(Message::ToggleMenu(MenuKind::File));

        let settings_btn = button(text("Settings").size(14))
            .style(if guard.open_menu == Some(MenuKind::Settings) {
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

        if let Some(tab) = guard.active_settings {
            let backdrop = mouse_area(
                container(center(opaque(
                    guard.settings_state.view(tab).map(Message::Settings),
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

        if let Some(menu) = guard.open_menu {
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

impl Controllable for AppState {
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

#[cfg(test)]
mod tests {
    use super::*;
    use daw_control::NodeId;

    #[test]
    fn shared_state_and_control_requests_drive_app_without_iced_bus() {
        let state = Arc::new(Mutex::new(AppState::default()));
        let graph = state
            .lock()
            .unwrap()
            .build_control_graph()
            .expect("graph build failed");
        let repaint = RepaintSignal::new();

        // Discover graph from root
        match handle_control_request(
            &state,
            &graph,
            &repaint,
            ControlRequest::Discover {
                start: NodeId::from("app"),
                max_depth: 1,
            },
        ) {
            ControlResponse::Nodes { nodes } => {
                assert_eq!(nodes.len(), 2);
                assert_eq!(nodes[0].id, NodeId::from("app"));
                assert_eq!(nodes[0].links, vec![NodeId::from("settings")]);
                assert_eq!(nodes[1].id, NodeId::from("settings"));
            }
            other => panic!("unexpected discover response: {:?}", other),
        }

        // Open Audio Settings directly via ControlRequest::Execute
        match handle_control_request(
            &state,
            &graph,
            &repaint,
            ControlRequest::Execute(Action::empty("app.settings.open_audio")),
        ) {
            ControlResponse::Executed { state: st, .. } => {
                assert_eq!(st["active_settings"], "audio");
            }
            other => panic!("unexpected execute response: {:?}", other),
        }

        // Verify live state reflects the mutation immediately
        match handle_control_request(
            &state,
            &graph,
            &repaint,
            ControlRequest::GetState {
                node: NodeId::from("app"),
            },
        ) {
            ControlResponse::State { state: st, .. } => {
                assert_eq!(st["active_settings"], "audio");
            }
            other => panic!("unexpected state response: {:?}", other),
        }

        // Close Settings cleanly so live monitoring releases hardware before test exits
        match handle_control_request(
            &state,
            &graph,
            &repaint,
            ControlRequest::Execute(Action::empty("app.settings.close")),
        ) {
            ControlResponse::Executed { state: st, .. } => {
                assert_eq!(st["active_settings"], Value::Null);
            }
            other => panic!("unexpected close response: {:?}", other),
        }
    }
}

//! The window, the two engines and the event loop.
//!
//! One main window. Servo draws into a borderless child window placed where Servo's area
//! is; the system webview's tabs are child views of the main window. The layout code
//! moves both, which is how the spike checks for flicker and z-order trouble.

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use engine_api::{Bounds, Engine, EngineKind, InputEvent, MouseButton, Url};
use engine_servo::ServoEngine;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{Window, WindowId};

use crate::cli::Command;
use crate::keys;
use crate::scenarios::{Scenario, Step};

#[derive(Debug, Clone, Copy)]
pub enum UserEvent {
    /// An engine has work to do on the UI thread.
    Wake,
}

/// Which engines are on screen, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Servo and the system webview, half the window each.
    SideBySide { swapped: bool, overlap: bool },
    /// One engine fills the window.
    Only(EngineKind),
}

/// How far Servo's area reaches into the other half when overlap is on (F2).
const OVERLAP_PX: u32 = 160;

pub struct Running {
    // Field order matters: engines drop before the windows they draw into.
    pub servo: Option<ServoEngine>,
    #[cfg(any(windows, target_os = "macos"))]
    pub system: Option<engine_system::SystemEngine>,
    servo_window: Option<Rc<Window>>,
    main: Rc<Window>,
    layout: Layout,
    cursor: PhysicalPosition<f64>,
    modifiers: ModifiersState,
}

impl Running {
    /// The engine of the given kind, if it is running.
    pub fn engine(&mut self, kind: EngineKind) -> Option<&mut dyn Engine> {
        match kind {
            EngineKind::Servo => self.servo.as_mut().map(|e| e as &mut dyn Engine),
            #[cfg(any(windows, target_os = "macos"))]
            EngineKind::System => self.system.as_mut().map(|e| e as &mut dyn Engine),
            #[cfg(not(any(windows, target_os = "macos")))]
            EngineKind::System => None,
        }
    }

    fn pump(&mut self) {
        if let Some(servo) = &mut self.servo {
            servo.pump();
        }
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(system) = &mut self.system {
            system.pump();
        }
    }

    /// Places Servo's child window and the system webview according to `self.layout`.
    fn relayout(&mut self) {
        let size = self.main.inner_size();
        let (servo_bounds, system_bounds) = match self.layout {
            Layout::Only(EngineKind::Servo) => (Some(full(size)), None),
            Layout::Only(EngineKind::System) => (None, Some(full(size))),
            Layout::SideBySide { swapped, overlap } => {
                let half = size.width / 2;
                let extra = if overlap { OVERLAP_PX.min(half) } else { 0 };
                let left = Bounds {
                    x: 0,
                    y: 0,
                    width: half,
                    height: size.height,
                };
                let right = Bounds {
                    x: half as i32,
                    y: 0,
                    width: size.width - half,
                    height: size.height,
                };
                let (mut servo, system) = if swapped {
                    (right, left)
                } else {
                    (left, right)
                };
                // Servo's area grows into the system webview's, so the two native views
                // overlap and we can see which one wins.
                servo.width += extra;
                if swapped {
                    servo.x -= extra as i32;
                }
                (Some(servo), Some(system))
            }
        };

        if let (Some(bounds), Some(window)) = (servo_bounds, &self.servo_window) {
            window.set_outer_position(PhysicalPosition::new(bounds.x, bounds.y));
            let _ = window.request_inner_size(PhysicalSize::new(bounds.width, bounds.height));
            if let Some(servo) = &mut self.servo {
                servo.set_bounds(bounds);
            }
        }
        #[cfg(any(windows, target_os = "macos"))]
        if let (Some(bounds), Some(system)) = (system_bounds, &mut self.system) {
            system.set_bounds(bounds);
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = system_bounds;
    }

    fn print_memory(&self) {
        match platform::snapshot_process_tree() {
            Ok(snapshot) => {
                log::info!(
                    "memory: {} private in {} processes, system commit {}",
                    platform::mib(snapshot.total_private_bytes),
                    snapshot.processes.len(),
                    platform::mib(snapshot.system_commit_bytes),
                );
                for process in &snapshot.processes {
                    log::info!(
                        "  {:>6} {:<28} {}",
                        process.pid,
                        process.name,
                        platform::mib(process.private_bytes)
                    );
                }
            }
            Err(error) => log::warn!("memory: {error}"),
        }
    }
}

fn full(size: PhysicalSize<u32>) -> Bounds {
    Bounds {
        x: 0,
        y: 0,
        width: size.width,
        height: size.height,
    }
}

pub struct App {
    command: Command,
    proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>,
    running: Option<Running>,
    scenario: Option<Box<dyn Scenario>>,
    error: Option<anyhow::Error>,
}

impl App {
    pub fn new(command: Command, proxy: EventLoopProxy<UserEvent>) -> Self {
        Self {
            command,
            proxy: Arc::new(Mutex::new(proxy)),
            running: None,
            scenario: None,
            error: None,
        }
    }

    /// Called after the event loop ends. Reports a startup or scenario error, if any.
    pub fn finish(self) -> Result<()> {
        match self.error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let proxy = self.proxy.clone();
        Arc::new(move || {
            if let Ok(proxy) = proxy.lock() {
                let _ = proxy.send_event(UserEvent::Wake);
            }
        })
    }

    fn start(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let (layout, title) = match &self.command {
            Command::SideBySide { .. } => (
                Layout::SideBySide {
                    swapped: false,
                    overlap: false,
                },
                "spike: Servo (left) and system webview (right)",
            ),
            Command::Memory(options) => (Layout::Only(options.engine), "spike: memory test"),
            Command::Sites(_) => (Layout::Only(EngineKind::Servo), "spike: site test"),
        };

        let main = Rc::new(
            event_loop.create_window(
                Window::default_attributes()
                    .with_title(title)
                    .with_inner_size(LogicalSize::new(1400.0, 900.0)),
            )?,
        );
        let scale = main.scale_factor() as f32;

        let wants_servo = matches!(
            layout,
            Layout::SideBySide { .. } | Layout::Only(EngineKind::Servo)
        );
        let wants_system = matches!(
            layout,
            Layout::SideBySide { .. } | Layout::Only(EngineKind::System)
        );

        let (servo_window, servo) = if wants_servo {
            let parent = main.window_handle()?.as_raw();
            let attributes = Window::default_attributes()
                .with_decorations(false)
                .with_inner_size(main.inner_size());
            // SAFETY: `parent` is the main window, which outlives the child: `Running`
            // drops the child window before the main one.
            let attributes = unsafe { attributes.with_parent_window(Some(parent)) };
            let window = Rc::new(event_loop.create_window(attributes)?);
            let size = window.inner_size();
            let redraw_window = window.clone();
            let engine = ServoEngine::new(
                event_loop.display_handle()?,
                window.window_handle()?,
                size.width,
                size.height,
                scale,
                self.waker(),
                Rc::new(move || redraw_window.request_redraw()),
            )
            .map_err(|e| anyhow!("starting Servo: {e}"))?;
            // Measure with the ad blocker on, as the browser runs.
            engine.set_content_filter(Rc::new(std::cell::RefCell::new(
                content_filter::Filter::load(),
            )));
            (Some(window), Some(engine))
        } else {
            (None, None)
        };

        #[cfg(any(windows, target_os = "macos"))]
        let system = if wants_system {
            let parent = main.window_handle()?.as_raw();
            // SAFETY: the main window outlives the engine: `Running` drops engines first.
            Some(
                unsafe {
                    engine_system::SystemEngine::new(parent, full(main.inner_size()), self.waker())
                }
                .map_err(|e| anyhow!("starting the system webview: {e}"))?,
            )
        } else {
            None
        };
        #[cfg(not(any(windows, target_os = "macos")))]
        if wants_system {
            anyhow::bail!("the system webview is only available on Windows and macOS");
        }

        let mut running = Running {
            servo,
            #[cfg(any(windows, target_os = "macos"))]
            system,
            servo_window,
            main,
            layout,
            cursor: PhysicalPosition::default(),
            modifiers: ModifiersState::empty(),
        };
        running.relayout();

        match &self.command {
            Command::SideBySide { left, right } => {
                open(&mut running, EngineKind::Servo, left)?;
                if wants_system {
                    open(&mut running, EngineKind::System, right)?;
                }
                log::info!("F1 swap sides, F2 overlap, F3 memory, F4 reload, Esc quit");
            }
            Command::Memory(options) => {
                self.scenario = Some(Box::new(crate::scenarios::Memory::new(options.clone())));
            }
            Command::Sites(options) => {
                self.scenario = Some(Box::new(crate::scenarios::Sites::new(options.clone())?));
            }
        }
        self.running = Some(running);
        Ok(())
    }

    fn step_scenario(&mut self, event_loop: &ActiveEventLoop) {
        let (Some(running), Some(mut scenario)) = (self.running.as_mut(), self.scenario.take())
        else {
            return;
        };
        match scenario.step(running) {
            Ok(Step::Wait(until)) => {
                self.scenario = Some(scenario);
                let until = until.max(Instant::now());
                event_loop.set_control_flow(ControlFlow::WaitUntil(until));
            }
            Ok(Step::Done) => event_loop.exit(),
            Err(error) => {
                self.error = Some(error);
                event_loop.exit();
            }
        }
    }

    fn handle_key(&mut self, event_loop: &ActiveEventLoop, key: &Key) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        match key {
            Key::Named(NamedKey::Escape) => event_loop.exit(),
            Key::Named(NamedKey::F1) => {
                if let Layout::SideBySide { swapped, overlap } = running.layout {
                    running.layout = Layout::SideBySide {
                        swapped: !swapped,
                        overlap,
                    };
                    running.relayout();
                }
            }
            Key::Named(NamedKey::F2) => {
                if let Layout::SideBySide { swapped, overlap } = running.layout {
                    running.layout = Layout::SideBySide {
                        swapped,
                        overlap: !overlap,
                    };
                    running.relayout();
                }
            }
            Key::Named(NamedKey::F3) => running.print_memory(),
            Key::Named(NamedKey::F4) => {
                for kind in [EngineKind::Servo, EngineKind::System] {
                    if let Some(engine) = running.engine(kind)
                        && let Some(tab) = engine.active_tab()
                    {
                        let _ = engine.reload(tab);
                    }
                }
            }
            _ => {}
        }
    }
}

fn open(running: &mut Running, kind: EngineKind, url: &Url) -> Result<()> {
    let engine = running
        .engine(kind)
        .with_context(|| format!("{kind} engine is not running"))?;
    engine.open_tab(url).map_err(|e| anyhow!("{kind}: {e}"))?;
    Ok(())
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_some() {
            return;
        }
        if let Err(error) = self.start(event_loop) {
            self.error = Some(error);
            event_loop.exit();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: UserEvent) {
        if let Some(running) = &mut self.running {
            running.pump();
        }
        self.step_scenario(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.scenario.is_some() {
            self.step_scenario(event_loop);
        }
        // A Servo draw that was put off to keep to the display's frame rate.
        if let Some(running) = &self.running
            && let (Some(servo), Some(window)) = (&running.servo, &running.servo_window)
            && let Some(due) = servo.paint_due()
        {
            if due <= Instant::now() {
                window.request_redraw();
            } else {
                let wake = match event_loop.control_flow() {
                    ControlFlow::WaitUntil(until) => until.min(due),
                    _ => due,
                };
                event_loop.set_control_flow(ControlFlow::WaitUntil(wake));
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        running.pump();
        let is_servo = running
            .servo_window
            .as_ref()
            .is_some_and(|w| w.id() == window_id);

        match event {
            WindowEvent::CloseRequested if !is_servo => event_loop.exit(),
            WindowEvent::Resized(_) if !is_servo => running.relayout(),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(servo) = &mut running.servo {
                    servo.set_scale_factor(scale_factor as f32);
                }
            }
            WindowEvent::RedrawRequested if is_servo => {
                if let Some(servo) = &mut running.servo {
                    servo.paint();
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => running.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed
                    && matches!(
                        event.logical_key,
                        Key::Named(
                            NamedKey::F1
                                | NamedKey::F2
                                | NamedKey::F3
                                | NamedKey::F4
                                | NamedKey::Escape
                        )
                    )
                {
                    self.handle_key(event_loop, &event.logical_key.clone());
                } else if is_servo
                    && let (Some(servo), Some(key)) = (
                        &mut running.servo,
                        keys::to_keyboard_event(&event, running.modifiers),
                    )
                {
                    servo.handle_input(InputEvent::Keyboard(key));
                }
            }
            WindowEvent::CursorMoved { position, .. } if is_servo => {
                running.cursor = position;
                if let Some(servo) = &mut running.servo {
                    servo.handle_input(InputEvent::MouseMove {
                        x: position.x as f32,
                        y: position.y as f32,
                    });
                }
            }
            WindowEvent::CursorLeft { .. } if is_servo => {
                if let Some(servo) = &mut running.servo {
                    servo.handle_input(InputEvent::MouseLeft);
                }
            }
            WindowEvent::MouseInput { state, button, .. } if is_servo => {
                let button = match button {
                    winit::event::MouseButton::Left => MouseButton::Primary,
                    winit::event::MouseButton::Right => MouseButton::Secondary,
                    winit::event::MouseButton::Middle => MouseButton::Middle,
                    winit::event::MouseButton::Back => MouseButton::Back,
                    winit::event::MouseButton::Forward => MouseButton::Forward,
                    winit::event::MouseButton::Other(_) => return,
                };
                let (x, y) = (running.cursor.x as f32, running.cursor.y as f32);
                if let Some(servo) = &mut running.servo {
                    servo.handle_input(InputEvent::MouseButton {
                        button,
                        pressed: state == ElementState::Pressed,
                        x,
                        y,
                    });
                }
            }
            WindowEvent::MouseWheel { delta, .. } if is_servo => {
                // Wheel notches go to Servo as lines, which the engine scrolls smoothly;
                // touchpads already send pixels.
                let (dx, dy, lines) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y), true),
                    MouseScrollDelta::PixelDelta(p) => (p.x, p.y, false),
                };
                let (x, y) = (running.cursor.x as f32, running.cursor.y as f32);
                if let Some(servo) = &mut running.servo {
                    servo.handle_input(InputEvent::Wheel {
                        dx,
                        dy,
                        lines,
                        x,
                        y,
                    });
                }
            }
            _ => {}
        }
    }
}

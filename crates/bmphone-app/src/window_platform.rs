//! MODULE_CONTRACT: Display-server `winit` event-loop builder hook isolating Linux Wayland/X11 off-main-thread window creation from `main.rs`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; enables `with_any_thread(true)` so each `eframe` window session runs on its own dedicated thread and drops its display socket cleanly on hide-to-tray.
//! SAFETY_AND_RT: Invoked once per desktop window open session; never called on real-time paths.

/// Returns an `eframe::EventLoopBuilderHook` enabling off-main-thread `EventLoop` creation on Wayland and X11.
pub fn configure_off_main_thread_event_loop() -> eframe::EventLoopBuilderHook {
    Box::new(|builder| {
        #[cfg(target_os = "linux")]
        {
            winit::platform::wayland::EventLoopBuilderExtWayland::with_any_thread(builder, true);
            winit::platform::x11::EventLoopBuilderExtX11::with_any_thread(builder, true);
        }
    })
}


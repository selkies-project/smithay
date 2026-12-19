use std::{
    os::unix::net::UnixStream,
    sync::Arc,
    time::{Duration, Instant},
};

use smithay::{
    delegate_dispatch2,
    utils::{Logical, Rectangle, Serial},
    wayland::{
        compositor::{self, CompositorClientState, CompositorHandler, CompositorState},
        shell::xdg::{
            PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
            XdgShellState,
        },
    },
};
use wayland_client::{
    Connection, Dispatch as CDispatch, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_compositor, wl_registry, wl_subcompositor, wl_subsurface, wl_surface},
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_server::{
    Client as ServerClient, Display,
    backend::{ClientData, ClientId, DisconnectReason},
    protocol::{wl_seat, wl_surface::WlSurface},
};

struct Server {
    compositor: CompositorState,
    xdg_shell: XdgShellState,
    surfaces: Vec<WlSurface>,
}
impl CompositorHandler for Server {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a ServerClient) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor
    }
    fn new_surface(&mut self, surface: &WlSurface) {
        self.surfaces.push(surface.clone());
    }
    fn commit(&mut self, _: &WlSurface) {}
}
impl XdgShellHandler for Server {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell
    }
    fn new_toplevel(&mut self, _: ToplevelSurface) {}
    fn new_popup(&mut self, _: PopupSurface, _: PositionerState) {}
    fn grab(&mut self, _: PopupSurface, _: wl_seat::WlSeat, _: Serial) {}
    fn reposition_request(&mut self, _: PopupSurface, _: PositionerState, _: u32) {}
}
delegate_dispatch2!(Server);

#[derive(Default)]
struct ClientState {
    compositor: CompositorClientState,
}
impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

struct Client;
impl CDispatch<wl_registry::WlRegistry, GlobalListContents> for Client {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(Client: wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: wl_subcompositor::WlSubcompositor);
delegate_noop!(Client: wl_subsurface::WlSubsurface);
delegate_noop!(Client: ignore xdg_wm_base::XdgWmBase);
delegate_noop!(Client: ignore xdg_surface::XdgSurface);
delegate_noop!(Client: ignore xdg_toplevel::XdgToplevel);

/// What the client's roundtrip returned after it set a window geometry on an xdg_surface, the
/// surface a subsurface when `subsurface` holds and a toplevel otherwise, and the geometry the
/// server's pending state ever held for it.
fn set_geometry(subsurface: bool) -> (String, Option<Rectangle<i32, Logical>>) {
    let mut display = Display::<Server>::new().unwrap();
    let mut state = Server {
        compositor: CompositorState::new::<Server>(&display.handle()),
        xdg_shell: XdgShellState::new::<Server>(&display.handle()),
        surfaces: Vec::new(),
    };
    let (s, c) = UnixStream::pair().unwrap();
    display
        .handle()
        .insert_client(s, Arc::new(ClientState::default()))
        .unwrap();
    let client = std::thread::spawn(move || {
        let conn = Connection::from_socket(c).unwrap();
        let (globals, mut queue) = registry_queue_init::<Client>(&conn).unwrap();
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=6, ()).unwrap();
        let wm_base: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=1, ()).unwrap();
        let surface = compositor.create_surface(&qh, ());
        if subsurface {
            let subcompositor: wl_subcompositor::WlSubcompositor = globals.bind(&qh, 1..=1, ()).unwrap();
            let parent = compositor.create_surface(&qh, ());
            subcompositor.get_subsurface(&surface, &parent, &qh, ());
        }
        let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
        if !subsurface {
            xdg.get_toplevel(&qh, ());
        }
        xdg.set_window_geometry(1, 2, 30, 40);
        format!("{:?}", queue.roundtrip(&mut Client).map(|_| ()))
    });
    let mut geometry = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !client.is_finished() {
        assert!(Instant::now() < deadline, "client never finished");
        display.dispatch_clients(&mut state).unwrap();
        display.flush_clients().unwrap();
        if let Some(surface) = state.surfaces.first() {
            geometry = geometry.or(compositor::with_states(surface, |states| {
                states.cached_state.get::<SurfaceCachedState>().pending().geometry
            }));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    (client.join().unwrap(), geometry)
}

#[test]
fn a_toplevel_takes_its_window_geometry() {
    let (outcome, geometry) = set_geometry(false);
    assert_eq!(outcome, "Ok(())");
    assert_eq!(geometry, Some(Rectangle::new((1, 2).into(), (30, 40).into())));
}

#[test]
fn a_subsurface_is_refused_a_window_geometry() {
    let (outcome, geometry) = set_geometry(true);
    assert!(
        outcome.contains("Protocol") && outcome.contains("xdg_toplevel or xdg_popup"),
        "{outcome}"
    );
    assert_eq!(geometry, None);
}

use std::{
    os::{fd::AsFd, unix::net::UnixStream},
    sync::Arc,
    time::{Duration, Instant},
};

use smithay::{
    backend::allocator::{Format, Fourcc, Modifier, dmabuf::Dmabuf},
    delegate_dispatch2,
    wayland::{
        buffer::BufferHandler,
        compositor::{CompositorClientState, CompositorHandler, CompositorState},
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
    },
};
use wayland_client::{
    Connection, Dispatch as CDispatch, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_buffer, wl_compositor, wl_region, wl_registry},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1};
use wayland_server::{
    Client as ServerClient, Display,
    backend::{ClientData, ClientId, DisconnectReason},
    protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
};

struct Server {
    compositor: CompositorState,
    dmabuf: DmabufState,
    imports: usize,
}
impl CompositorHandler for Server {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a ServerClient) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor
    }
    fn commit(&mut self, _: &WlSurface) {}
}
impl BufferHandler for Server {
    fn buffer_destroyed(&mut self, _: &WlBuffer) {}
}
impl DmabufHandler for Server {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf
    }
    fn dmabuf_imported(&mut self, _: &DmabufGlobal, _: Dmabuf, notifier: ImportNotifier) {
        self.imports += 1;
        notifier.failed();
    }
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
delegate_noop!(Client: wl_region::WlRegion);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1);
delegate_noop!(Client: ignore zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1);

/// What the client's roundtrip returned after `request`, and how many buffers the compositor was
/// handed to import.
fn served(request: impl FnOnce(&globals::Globals, &QueueHandle<Client>) + Send + 'static) -> (String, usize) {
    let mut display = Display::<Server>::new().unwrap();
    let mut state = Server {
        compositor: CompositorState::new::<Server>(&display.handle()),
        dmabuf: DmabufState::new(),
        imports: 0,
    };
    let format = Format {
        code: Fourcc::Argb8888,
        modifier: Modifier::Linear,
    };
    state.dmabuf.create_global::<Server>(&display.handle(), [format]);
    let (s, c) = UnixStream::pair().unwrap();
    display
        .handle()
        .insert_client(s, Arc::new(ClientState::default()))
        .unwrap();
    let client = std::thread::spawn(move || {
        let conn = Connection::from_socket(c).unwrap();
        let (list, mut queue) = registry_queue_init::<Client>(&conn).unwrap();
        let qh = queue.handle();
        let globals = globals::Globals {
            compositor: list.bind(&qh, 1..=6, ()).unwrap(),
            dmabuf: list.bind(&qh, 3..=3, ()).unwrap(),
        };
        request(&globals, &qh);
        format!("{:?}", queue.roundtrip(&mut Client).map(|_| ()))
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !client.is_finished() {
        assert!(Instant::now() < deadline, "client never finished");
        display.dispatch_clients(&mut state).unwrap();
        display.flush_clients().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    (client.join().unwrap(), state.imports)
}

mod globals {
    use super::{wl_compositor, zwp_linux_dmabuf_v1};

    pub struct Globals {
        pub compositor: wl_compositor::WlCompositor,
        pub dmabuf: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    }
}

/// Asks for a buffer of `width` by `height` over one plane of an empty stride.
fn dmabuf(width: i32, height: i32) -> (String, usize) {
    served(move |globals, qh| {
        let file = tempfile::tempfile().unwrap();
        file.set_len(4096).unwrap();
        let params = globals.dmabuf.create_params(qh, ());
        params.add(file.as_fd(), 0, 0, 0, 0, 0);
        params.create(
            width,
            height,
            Fourcc::Argb8888 as u32,
            zwp_linux_buffer_params_v1::Flags::empty(),
        );
    })
}

#[test]
fn a_dmabuf_of_no_size_is_refused_before_its_import() {
    assert_eq!(dmabuf(16, 16).1, 1, "a valid one is handed over");
    for (width, height) in [(0, 1), (-1, 1), (1, 0)] {
        let (outcome, imports) = dmabuf(width, height);
        assert!(outcome.contains("invalid"), "{width}x{height}: {outcome}");
        assert_eq!(imports, 0, "{width}x{height}");
    }
}

#[test]
fn a_region_of_a_negative_size_does_not_end_the_compositor() {
    let (outcome, _) = served(|globals, qh| {
        let region = globals.compositor.create_region(qh, ());
        region.add(0, 0, -1, -1);
        region.subtract(0, 0, -1, 5);
    });
    assert_eq!(outcome, "Ok(())");
}

use std::{
    os::unix::net::UnixStream,
    sync::Arc,
    time::{Duration, Instant},
};

use smithay::{
    delegate_dispatch2,
    wayland::{
        buffer::BufferHandler,
        shm::{ShmHandler, ShmState},
    },
};
use wayland_client::{
    Connection, Dispatch as CDispatch, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_shm, wl_shm_pool},
};
use wayland_server::{
    Display,
    backend::{ClientData, ClientId, DisconnectReason},
    protocol::wl_buffer,
};

struct Server {
    shm: ShmState,
}
impl BufferHandler for Server {
    fn buffer_destroyed(&mut self, _: &wl_buffer::WlBuffer) {}
}
impl ShmHandler for Server {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}
delegate_dispatch2!(Server);

struct NoData;
impl ClientData for NoData {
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
impl CDispatch<wl_shm::WlShm, ()> for Client {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl CDispatch<wl_shm_pool::WlShmPool, ()> for Client {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn resize_to(size: i32) -> String {
    let mut display = Display::<Server>::new().unwrap();
    let mut state = Server {
        shm: ShmState::new::<Server>(&display.handle(), []),
    };
    let (s, c) = UnixStream::pair().unwrap();
    display.handle().insert_client(s, Arc::new(NoData)).unwrap();
    let client = std::thread::spawn(move || {
        let conn = Connection::from_socket(c).unwrap();
        let (globals, mut queue) = registry_queue_init::<Client>(&conn).unwrap();
        let qh = queue.handle();
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).unwrap();
        let fd = rustix::fs::memfd_create("pool", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
        rustix::fs::ftruncate(&fd, 4096).unwrap();
        let pool = shm.create_pool(std::os::fd::AsFd::as_fd(&fd), 4096, &qh, ());
        pool.resize(size);
        format!("{:?}", queue.roundtrip(&mut Client).map(|_| ()))
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !client.is_finished() {
        assert!(Instant::now() < deadline, "client never finished");
        display.dispatch_clients(&mut state).unwrap();
        display.flush_clients().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    client.join().unwrap()
}

#[test]
fn a_pool_resized_to_zero_is_refused_with_a_protocol_error() {
    let outcome = resize_to(0);
    assert!(
        outcome.contains("Protocol") && outcome.contains("invalid wl_shm_pool size"),
        "{outcome}"
    );
}

#[test]
fn a_pool_grown_is_accepted() {
    assert_eq!(resize_to(8192), "Ok(())");
}

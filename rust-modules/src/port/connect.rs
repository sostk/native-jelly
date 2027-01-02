//! The `main` of the program that stays while the app is closed (`src/connect.c`), a service of the
//! package. What it does is in [`closed`]; this gives it the bus.
use crate::stores::remote_control::closed;
use nj_platform::webos::service::Service;

impl closed::Surroundings for &'static Service {
    fn start_with_the_television(&self) -> bool {
        Service::start_with_the_television(self)
    }

    fn do_not_start_with_the_television(&self) {
        Service::do_not_start_with_the_television(self);
    }

    fn open_the_app(&self) {
        self.launch(nj_base::paths::app_id());
    }

    /// Under this program's own name: nothing says that the bus takes an anonymous call from a service,
    /// as it does from the app. So the storage client here has no way to start its helper
    /// (`storage::client::install_activator`).
    fn start_storage(&self) {
        self.start_other(&nj_platform::storage::client::service_name());
    }
}

fn run() -> Result<(), String> {
    // The name comes first: whoever holds it is the only one to touch the socket.
    let service: &'static Service = Box::leak(Box::new(Service::register(nj_base::paths::connect_service())?));
    nj_net::net::set_user_agent(crate::catalog::identity::user_agent());
    let _ = nj_net::net::global_init();
    let door = closed::listen(&nj_base::paths::connect_socket()).map_err(|e| format!("socket: {e}"))?;
    let started = std::time::Instant::now();
    closed::run(service, door, service.waker(), || service.wait(), || started.elapsed().as_millis() as u32);
    Ok(())
}

#[no_mangle]
pub extern "C" fn nj_connect_run() -> ! {
    // The app's own user runs it, and root does not, as for the storage helper.
    if unsafe { libc::getuid() } == 0 {
        nj_base::process::exit_now(1);
    }
    unsafe {
        libc::umask(0o077);
        // Rust's own `main` would have done this: an app that has gone must not end the program.
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    crate::app::boot::install_panic_logger();
    nj_base::eventlog::log("remote control (app closed): the program runs");
    let ended = run();
    let why = ended.as_ref().err().map(|why| format!(": {why}")).unwrap_or_default();
    nj_base::eventlog::log(&format!("remote control (app closed): the program ends{why}"));
    nj_base::process::exit_now(ended.is_err().into())
}

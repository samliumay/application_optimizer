//! The web API and the page, as `app.py` and `desktop_auth.py` serve them.
//!
//! * Same routes, methods, query parameters, JSON shapes, status codes and error JSON as the Python
//!   app (docs/rust-port/inventory.md, "Routes"). The page in `static/` is unchanged and built in.
//! * Only this computer and the app's own page are answered ([`auth::is_local_request`]); with a
//!   desktop secret, only requests that carry it ([`auth::DesktopAuth`]).
//! * The HTTP layer (axum on tokio) only moves bytes. [`routes::dispatch`] turns an [`http::HttpRequest`]
//!   into an [`http::HttpResponse`] on a blocking thread, so routes are plain synchronous code and can be
//!   tested without a socket.
//!
//! [`serve`] starts it in-process (the desktop app and `giga serve` both use it).

pub mod api;
pub mod auth;
pub mod http;
pub mod routes;
pub mod server;
pub mod state;
pub mod static_files;

pub use server::{ServerConfig, ServerHandle, run_until_signal, serve};
pub use state::AppState;

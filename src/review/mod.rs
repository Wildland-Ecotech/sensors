//! `sensors review`: a web interface for the readings and log lines, served
//! on this computer only. New lines can be read from the log folders already
//! imported, as `sensors analyze` does; a folder never imported needs
//! `sensors analyze` once.
//!
//! `sensors live` serves the same Sensors pages to anyone, and nothing
//! else: no History, which would show everything said in the channels, and
//! no Analyze, which it does by itself. See [`Site`].
//!
//! Pages look like the main website, wildland.eco: its colors in
//! `style.css` and its fonts, built in from `fonts/` and served under
//! `/fonts/`.
//!
//! Pages are built on the server with maud and use plain HTML forms, so
//! everything works without JavaScript. The only script is `chart.js`, which
//! adds hover tooltips to the charts. A form posts to an action, which
//! redirects back to a page, so reloading a page never repeats an action.
//! Each request opens the database on a blocking thread, since SQLite calls
//! block.
//!
//! The server comes from wot's `wot review`.

mod analyze;
mod chart;
mod history;
mod layout;
mod pages;
mod sensors;

use std::fmt::Display;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono_tz::Tz;
use maud::Markup;
use rusqlite::Connection;
use serde::Deserialize;
use tokio::net::TcpListener;

use crate::db;
use crate::live::Status;

const STYLE: &str = include_str!("style.css");
const CHART_SCRIPT: &str = include_str!("chart.js");

/// The main website's fonts, by the names `style.css` asks for them under
/// `/fonts/`.
const FONTS: [(&str, &[u8]); 3] = [
    (
        "RedHatDisplay-Bold.woff",
        include_bytes!("fonts/RedHatDisplay-Bold.woff"),
    ),
    (
        "ClashDisplay-Semibold.woff",
        include_bytes!("fonts/ClashDisplay-Semibold.woff"),
    ),
    (
        "Satoshi-Medium.woff",
        include_bytes!("fonts/Satoshi-Medium.woff"),
    ),
];

/// Which pages a server shows, and to whom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    /// `sensors review`: every page, on this computer only.
    Review,
    /// `sensors live`: the Sensors pages only, to anyone.
    Live,
}

/// The site this process serves, set once when its server starts. A
/// process serves one, and pages and errors are built far from the
/// request, so it is kept here rather than passed down to every one.
static SITE: OnceLock<Site> = OnceLock::new();

/// The site this process serves: the review until a live site starts.
fn site() -> Site {
    SITE.get().copied().unwrap_or(Site::Review)
}

/// The time zone the live site's logs are in, set once when it starts.
/// The review, which reads logs from anywhere, has none.
static ZONE: OnceLock<Tz> = OnceLock::new();

/// What people call the live site's time zone, such as `Mountain Time`, or
/// `None` in the review.
fn zone_name() -> Option<String> {
    ZONE.get().map(|zone| zone_words(zone.name()))
}

/// What people call a time zone: `Mountain Time` for `America/Denver`, and
/// for zones without a name here, their place, such as `Berlin time`.
fn zone_words(name: &str) -> String {
    let known = match name {
        "America/New_York" | "America/Detroit" | "America/Toronto" => "Eastern Time",
        "America/Chicago" | "America/Winnipeg" => "Central Time",
        "America/Denver" | "America/Boise" | "America/Phoenix" | "America/Edmonton" => {
            "Mountain Time"
        }
        "America/Los_Angeles" | "America/Vancouver" => "Pacific Time",
        "America/Anchorage" => "Alaska Time",
        "Pacific/Honolulu" => "Hawaii Time",
        "UTC" | "Etc/UTC" => "UTC",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    let place = name.rsplit('/').next().unwrap_or(name).replace('_', " ");
    format!("{place} time")
}

#[derive(Clone)]
struct App {
    db: Arc<PathBuf>,
    /// Whether `sensors live` is in its channels, on the live site.
    status: Option<Status>,
}

/// Serves the review pages on 127.0.0.1 until the process is stopped.
pub fn run(db_path: &Path, port: u16) -> db::Result<()> {
    if !db_path.exists() {
        return Err(format!(
            "there is no database at {}; import logs first with sensors analyze",
            db_path.display()
        )
        .into());
    }
    // Upgrade the database once up front, so pages never have to.
    db::open(db_path)?;

    let _ = SITE.set(Site::Review);
    let app = App {
        db: Arc::new(db_path.to_path_buf()),
        status: None,
    };
    let router = Router::new()
        .merge(pages::routes())
        .merge(sensors::routes())
        .merge(history::routes())
        .merge(analyze::routes())
        .route("/style.css", get(style))
        .route("/chart.js", get(chart_script))
        .route("/fonts/{name}", get(font))
        .fallback(not_found)
        .with_state(app);

    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(address)
            .await
            .map_err(|err| format!("listening on {address}: {err}"))?;
        eprintln!(
            "Reviewing {} at http://{address}/ (press Ctrl+C to stop)",
            db_path.display()
        );
        axum::serve(listener, router).await?;
        Ok(())
    })
}

/// Serves the live site on `listener` until the process is stopped: the
/// Sensors pages, with the newest period at `/` too, and `/up` for the
/// health check, answering 200 while `status` says `sensors live` is in its
/// channels. Pages name `zone`, the time zone its logs are in. The database
/// must exist.
pub async fn serve_live(
    listener: TcpListener,
    db_path: PathBuf,
    status: Status,
    zone: Tz,
) -> io::Result<()> {
    let _ = SITE.set(Site::Live);
    let _ = ZONE.set(zone);
    let app = App {
        db: Arc::new(db_path),
        status: Some(status),
    };
    let router = Router::new()
        .merge(sensors::live_routes())
        .route("/up", get(up))
        .route("/style.css", get(style))
        .route("/chart.js", get(chart_script))
        .route("/fonts/{name}", get(font))
        .fallback(not_found)
        .with_state(app);
    axum::serve(listener, router).await
}

/// `/up`: 200 while `sensors live` is in its channels, and 503 while it
/// isn't, never cached.
async fn up(State(app): State<App>) -> Response {
    let (status, text) = if app.status.as_ref().is_some_and(Status::connected) {
        (StatusCode::OK, "OK\n")
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "Not in every channel on IRC\n",
        )
    };
    (
        status,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        text,
    )
        .into_response()
}

/// An error page with an HTTP status.
#[derive(Debug)]
struct PageError {
    status: StatusCode,
    message: String,
}

impl PageError {
    fn not_found(message: impl Into<String>) -> Self {
        PageError {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        PageError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }
}

impl IntoResponse for PageError {
    fn into_response(self) -> Response {
        let title = if self.status == StatusCode::NOT_FOUND {
            "Not found"
        } else {
            "Error"
        };
        let page = layout::page(
            title,
            &Flash::default(),
            pages::error(&self.message, site()),
        );
        (self.status, page).into_response()
    }
}

type PageResult = Result<Markup, PageError>;

/// Runs database work on a blocking thread with its own connection.
async fn with_db<T, F>(app: &App, work: F) -> Result<T, PageError>
where
    T: Send + 'static,
    F: FnOnce(&mut Connection) -> Result<T, PageError> + Send + 'static,
{
    let path = Arc::clone(&app.db);
    tokio::task::spawn_blocking(move || {
        let mut conn = db::open(&path)
            .map_err(|err| PageError::internal(format!("opening the database: {err}")))?;
        work(&mut conn)
    })
    .await
    .map_err(|err| PageError::internal(format!("the page failed to build: {err}")))?
}

/// Turns a database error into an error page.
fn internal(err: impl Display) -> PageError {
    PageError::internal(format!("reading the database: {err}"))
}

/// A notice or error carried in the address, shown at the top of the page.
#[derive(Default, Deserialize)]
struct Flash {
    notice: Option<String>,
    error: Option<String>,
}

/// A form field, or `None` when it was left blank.
fn filled(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

async fn style() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLE)
}

async fn chart_script() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        CHART_SCRIPT,
    )
}

/// A font of the main website. Browsers keep it for a week.
async fn font(AxumPath(name): AxumPath<String>) -> Response {
    match FONTS.iter().find(|(known, _)| *known == name) {
        Some((_, bytes)) => (
            [
                (header::CONTENT_TYPE, "font/woff"),
                (header::CACHE_CONTROL, "public, max-age=604800"),
            ],
            *bytes,
        )
            .into_response(),
        None => PageError::not_found("There is no font here.").into_response(),
    }
}

async fn not_found() -> PageError {
    PageError::not_found("There is no page here.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn answers_the_health_check() {
        let status = Status::default();
        let app = App {
            db: Arc::new(PathBuf::new()),
            status: Some(status.clone()),
        };
        let answer = up(State(app.clone())).await;
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            answer.headers()[header::CACHE_CONTROL].to_str().unwrap(),
            "no-store"
        );
        status.set_connected(true);
        assert_eq!(up(State(app)).await.status(), StatusCode::OK);
    }

    #[test]
    fn names_time_zones_as_people_do() {
        assert_eq!(zone_words("America/Denver"), "Mountain Time");
        assert_eq!(zone_words("America/Los_Angeles"), "Pacific Time");
        assert_eq!(zone_words("UTC"), "UTC");
        // Zones without a name here go by their place.
        assert_eq!(zone_words("Europe/Berlin"), "Berlin time");
        assert_eq!(
            zone_words("America/Argentina/Buenos_Aires"),
            "Buenos Aires time"
        );
    }

    #[tokio::test]
    async fn serves_the_main_websites_fonts() {
        for (name, _) in FONTS {
            let answer = font(AxumPath(name.to_string())).await;
            assert_eq!(answer.status(), StatusCode::OK, "{name}");
            assert_eq!(
                answer.headers()[header::CONTENT_TYPE].to_str().unwrap(),
                "font/woff"
            );
        }
        let missing = font(AxumPath("Other.woff".to_string())).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn treats_blank_fields_as_missing() {
        assert_eq!(filled(&Some("  ".into())), None);
        assert_eq!(filled(&Some(" x ".into())), Some("x"));
        assert_eq!(filled(&None), None);
    }
}

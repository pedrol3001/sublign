use std::{fmt, sync::Arc};

use axum::{
    Json, Router,
    extract::{OriginalUri, Path, Request, State},
    http::{
        HeaderValue, Method, StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS},
    },
    middleware::{Next, from_fn, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::get,
};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use sublign_application::{DeliverError, DeliverSubtitle, ListSubtitles, ports::SourceError};
use sublign_domain::video::{ContentId, VideoIdentity};
use sublign_infrastructure::parsing::write_srt;
use subtle::ConstantTimeEq;
use tower_http::cors::{Any, CorsLayer};

use crate::{
    stremio::{MANIFEST, SubtitleList, add_extras},
    ticket::TicketOffice,
};

/// What the routes need. Cheap to clone.
#[derive(Clone)]
pub struct Addon(Arc<Parts>);

struct Parts {
    list: ListSubtitles,
    deliver: DeliverSubtitle,
    tickets: TicketOffice,
    base_url: String,
    access_token: Option<SecretString>,
}

impl fmt::Debug for Addon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Addon").finish_non_exhaustive()
    }
}

impl Addon {
    pub fn new(
        list: ListSubtitles,
        deliver: DeliverSubtitle,
        tickets: TicketOffice,
        base_url: String,
        access_token: Option<SecretString>,
    ) -> Self {
        Self(Arc::new(Parts {
            list,
            deliver,
            tickets,
            base_url,
            access_token,
        }))
    }

    /// With an access token, the addon only exists under `/{token}`. Subtitles
    /// need none, because their links are signed.
    pub fn router(self) -> Router {
        let protocol = Router::new()
            .route("/manifest.json", get(manifest))
            .route("/subtitles/{kind}/{id}", get(list_subtitles))
            .route("/subtitles/{kind}/{id}/{extras}", get(list_subtitles));
        let protocol = if self.0.access_token.is_some() {
            let guard = from_fn_with_state(self.clone(), require_token);
            Router::new().nest("/{token}", protocol.route_layer(guard))
        } else {
            protocol
        };
        // Stremio's web player reads addons from another origin.
        let cors = CorsLayer::new()
            .allow_origin(Any)
            .allow_methods([Method::GET])
            .allow_headers(Any);
        protocol
            .route("/subtitle/{ticket}", get(deliver_subtitle))
            .route("/health", get(|| async { "ok" }))
            .layer(from_fn(add_safe_headers))
            .layer(cors)
            .with_state(self)
    }
}

#[derive(Deserialize)]
struct Token {
    token: String,
}

async fn require_token(
    State(addon): State<Addon>,
    Path(Token { token }): Path<Token>,
    request: Request,
    next: Next,
) -> Response {
    let expected = addon
        .0
        .access_token
        .as_ref()
        .map_or("", |token| token.expose_secret());
    if bool::from(token.as_bytes().ct_eq(expected.as_bytes())) {
        next.run(request).await
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn add_safe_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

async fn manifest() -> impl IntoResponse {
    ([(CACHE_CONTROL, "public, max-age=3600")], Json(MANIFEST))
}

#[derive(Deserialize)]
struct Subject {
    id: String,
    extras: Option<String>,
}

async fn list_subtitles(
    State(addon): State<Addon>,
    Path(subject): Path<Subject>,
    OriginalUri(uri): OriginalUri,
) -> Response {
    let without_ending = |text: &str| text.strip_suffix(".json").unwrap_or(text).to_owned();
    let Ok(content) = without_ending(&subject.id).parse::<ContentId>() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Taken from the address as it was sent: in the decoded form, an `&` in a
    // file name looks like the start of the next value.
    let extras = match subject.extras {
        Some(_) => uri.path().rsplit('/').next().map_or_default(without_ending),
        None => String::new(),
    };
    let video = add_extras(VideoIdentity::new(content), &extras);
    let listing = addon.0.list.execute(&video).await;
    tracing::info!(%content, offers = listing.offers.len(), complete = listing.complete, "listed");
    match SubtitleList::new(listing, &addon.0.base_url, &addon.0.tickets) {
        Ok(list) => {
            let cache = format!("public, max-age={}", list.cache_max_age());
            ([(CACHE_CONTROL, cache)], Json(list)).into_response()
        }
        Err(error) => {
            tracing::error!(%error, "cannot make a link");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn deliver_subtitle(State(addon): State<Addon>, Path(ticket): Path<String>) -> Response {
    let ticket = ticket.strip_suffix(".srt").unwrap_or(&ticket);
    let Ok(request) = addon.0.tickets.read(ticket) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let content = request.video.content();
    match addon.0.deliver.execute(request).await {
        Ok(delivery) => {
            let cache = if delivery.is_final() {
                "public, max-age=86400"
            } else {
                "no-store"
            };
            let headers = [
                (CONTENT_TYPE, "application/x-subrip; charset=utf-8"),
                (CACHE_CONTROL, cache),
            ];
            (headers, write_srt(&delivery.track)).into_response()
        }
        Err(error) => {
            tracing::warn!(%content, %error, "no subtitle to deliver");
            (
                status_of(&error),
                [(CACHE_CONTROL, "no-store")],
                error.to_string(),
            )
                .into_response()
        }
    }
}

const fn status_of(error: &DeliverError) -> StatusCode {
    match error {
        DeliverError::UnknownSource(_)
        | DeliverError::TranslationDisabled
        | DeliverError::NothingToTranslate(_)
        | DeliverError::Source(SourceError::NotFound) => StatusCode::NOT_FOUND,
        DeliverError::Source(SourceError::RateLimited | SourceError::QuotaExceeded) => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        DeliverError::Source(_) | DeliverError::Translation(_) => StatusCode::BAD_GATEWAY,
        DeliverError::TimedOut => StatusCode::GATEWAY_TIMEOUT,
        DeliverError::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

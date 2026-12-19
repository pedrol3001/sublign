//! The only way out to the network. Every adapter names the hosts it needs, and
//! requests to other hosts are refused, also when a redirect leads there.

use std::{sync::Arc, time::Duration};

use reqwest::{
    Client, Method, RequestBuilder, Response, StatusCode,
    header::{HeaderMap, RETRY_AFTER},
    redirect,
};
use url::Url;

const USER_AGENT: &str = concat!("Sublign v", env!("CARGO_PKG_VERSION"));
const MAX_REDIRECTS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HttpError {
    #[error("refused to contact a host that is not on the list")]
    ForbiddenHost,
    #[error("the answer is larger than {0} bytes")]
    TooLarge(usize),
    #[error("{0}")]
    Transport(String),
}

impl From<reqwest::Error> for HttpError {
    fn from(error: reqwest::Error) -> Self {
        // Addresses can hold keys, or be secret links themselves.
        let error = error.without_url();
        // The outer message is only "error sending request".
        let cause = std::iter::successors(std::error::Error::source(&error), |e| e.source()).last();
        Self::Transport(cause.map_or_else(|| error.to_string(), ToString::to_string))
    }
}

/// The hosts that a client may talk to, including their subdomains.
#[derive(Debug, Clone)]
pub struct AllowedHosts {
    domains: Arc<[String]>,
    scheme: &'static str,
}

impl AllowedHosts {
    /// Only over HTTPS.
    pub fn new(domains: &[&str]) -> Self {
        Self {
            domains: domains.iter().map(|domain| (*domain).to_owned()).collect(),
            scheme: "https",
        }
    }

    /// A server on this computer, for tests and local measurements.
    pub fn loopback() -> Self {
        Self {
            domains: Arc::new(["127.0.0.1".to_owned()]),
            scheme: "http",
        }
    }

    fn allows(&self, url: &Url) -> bool {
        url.scheme() == self.scheme
            && url.username().is_empty()
            && url.host_str().is_some_and(|host| {
                self.domains.iter().any(|domain| {
                    host == domain
                        || host
                            .strip_suffix(domain.as_str())
                            .is_some_and(|subdomain| subdomain.ends_with('.'))
                })
            })
    }
}

#[derive(Debug, Clone)]
pub struct HttpClient {
    client: Client,
    hosts: AllowedHosts,
}

impl HttpClient {
    pub fn new(hosts: AllowedHosts, timeout: Duration) -> Result<Self, HttpError> {
        let redirects = {
            let hosts = hosts.clone();
            redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() > MAX_REDIRECTS {
                    attempt.error("too many redirects")
                } else if hosts.allows(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.error("a redirect to a host that is not on the list")
                }
            })
        };
        let client = Client::builder()
            .user_agent(USER_AGENT)
            .redirect(redirects)
            .connect_timeout(Duration::from_secs(5))
            .timeout(timeout)
            .build()?;
        Ok(Self { client, hosts })
    }

    pub fn request(&self, method: Method, url: &str) -> Result<RequestBuilder, HttpError> {
        let url = Url::parse(url).map_err(|_| HttpError::ForbiddenHost)?;
        if self.hosts.allows(&url) {
            Ok(self.client.request(method, url))
        } else {
            Err(HttpError::ForbiddenHost)
        }
    }

    pub fn get(&self, url: &str) -> Result<RequestBuilder, HttpError> {
        self.request(Method::GET, url)
    }
}

/// Reads a body, but stops when it gets larger than `limit`.
pub async fn read_body(mut response: Response, limit: usize) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > limit {
            return Err(HttpError::TooLarge(limit));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// How long the server asks to wait, within reason.
pub(crate) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let seconds = headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds).min(Duration::from_mins(5)))
}

pub(crate) fn is_temporary(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

    use super::*;

    fn allows(url: &str) -> bool {
        AllowedHosts::new(&["example.com"]).allows(&Url::parse(url).unwrap())
    }

    #[test]
    fn only_listed_hosts_over_https_are_allowed() {
        assert!(allows("https://example.com/a"));
        assert!(allows("https://dl.example.com/a"));
        assert!(!allows("http://example.com/a"));
        assert!(!allows("https://notexample.com/a"));
        assert!(!allows("https://example.com.evil.net/a"));
        assert!(!allows("https://user@example.com/a"));
        assert!(!allows("https://127.0.0.1/"));
        assert!(!allows("file:///etc/passwd"));
    }

    fn client() -> HttpClient {
        HttpClient::new(AllowedHosts::loopback(), Duration::from_secs(2)).unwrap()
    }

    #[tokio::test]
    async fn a_redirect_cannot_leave_the_list() {
        let server = MockServer::start().await;
        let elsewhere = server.uri().replace("127.0.0.1", "localhost");
        Mock::given(path("/out"))
            .respond_with(ResponseTemplate::new(302).insert_header("Location", elsewhere))
            .mount(&server)
            .await;
        let request = client()
            .get(&format!("{}/out?key=SECRET", server.uri()))
            .unwrap();
        let error = HttpError::from(request.send().await.unwrap_err()).to_string();
        assert!(error.contains("not on the list"), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
        assert_eq!(
            client().get("http://localhost/").err(),
            Some(HttpError::ForbiddenHost)
        );
    }

    #[tokio::test]
    async fn large_bodies_are_cut_off() {
        let server = MockServer::start().await;
        Mock::given(path("/"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes([0; 100]))
            .mount(&server)
            .await;
        let get = || async { client().get(&server.uri()).unwrap().send().await.unwrap() };
        assert_eq!(
            read_body(get().await, 99).await,
            Err(HttpError::TooLarge(99))
        );
        assert_eq!(read_body(get().await, 100).await.unwrap().len(), 100);
    }
}

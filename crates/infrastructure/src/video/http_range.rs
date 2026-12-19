use std::{ops::Range, time::Duration};

use async_trait::async_trait;
use reqwest::{
    StatusCode,
    header::{CONTENT_RANGE, RANGE},
};
use sublign_application::ports::{ReaderError, VideoLocation};

use super::range::RangeSource;
use crate::http::{HttpClient, is_temporary, read_body, retry_after};

const ATTEMPTS: u32 = 3;

/// Reads a file through HTTP range requests.
pub(super) struct HttpRangeSource {
    client: HttpClient,
    location: VideoLocation,
}

impl HttpRangeSource {
    pub const fn new(client: HttpClient, location: VideoLocation) -> Self {
        Self { client, location }
    }

    /// The error comes with how long to wait, if another try makes sense.
    async fn try_read(
        &self,
        range: &Range<u64>,
    ) -> Result<Vec<u8>, (ReaderError, Option<Duration>)> {
        let unavailable = |error: &dyn ToString| ReaderError::Unavailable(error.to_string());
        let wait = Some(Duration::from_millis(500));
        let response = self
            .client
            .get(self.location.secret_address())
            .map_err(|error| (unavailable(&error), None))?
            .header(RANGE, format!("bytes={}-{}", range.start, range.end - 1))
            .send()
            .await
            .map_err(|error| (unavailable(&crate::http::HttpError::from(error)), wait))?;
        let status = response.status();
        if is_temporary(status) {
            let wait = retry_after(response.headers()).or(wait);
            return Err((unavailable(&status), wait));
        }
        // Anything but "partial content" would send the file from its start.
        let expected = format!("bytes {}-{}/", range.start, range.end - 1);
        let answers_range = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with(&expected));
        if status != StatusCode::PARTIAL_CONTENT || !answers_range {
            let reason = format!("the server does not serve parts of the file ({status})");
            return Err((ReaderError::Unavailable(reason), None));
        }
        let size = usize::try_from(range.end - range.start).unwrap_or(usize::MAX);
        let body = read_body(response, size)
            .await
            .map_err(|error| (unavailable(&error), wait))?;
        if body.len() == size {
            Ok(body)
        } else {
            Err((
                ReaderError::Unavailable("the connection ended early".to_owned()),
                wait,
            ))
        }
    }
}

#[async_trait]
impl RangeSource for HttpRangeSource {
    fn len(&self) -> u64 {
        self.location.size()
    }

    async fn read(&self, range: Range<u64>) -> Result<Vec<u8>, ReaderError> {
        let mut attempt = 1;
        loop {
            match self.try_read(&range).await {
                Err((_, Some(wait))) if attempt < ATTEMPTS => {
                    tokio::time::sleep(wait * attempt).await;
                    attempt += 1;
                }
                result => return result.map_err(|(error, _)| error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::header};

    use super::*;
    use crate::http::AllowedHosts;

    fn source(server: &MockServer) -> HttpRangeSource {
        let client = HttpClient::new(AllowedHosts::loopback(), Duration::from_secs(2)).unwrap();
        HttpRangeSource::new(client, VideoLocation::new(server.uri(), 100))
    }

    fn part(body: &'static [u8]) -> ResponseTemplate {
        ResponseTemplate::new(206)
            .insert_header("Content-Range", "bytes 10-13/100")
            .set_body_bytes(body)
    }

    #[tokio::test]
    async fn a_busy_server_is_asked_again() {
        let server = MockServer::start().await;
        let busy = ResponseTemplate::new(429).insert_header("Retry-After", "0");
        Mock::given(header("Range", "bytes=10-13"))
            .respond_with(busy)
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(header("Range", "bytes=10-13"))
            .respond_with(part(b"abcd"))
            .mount(&server)
            .await;
        assert_eq!(source(&server).read(10..14).await.unwrap(), b"abcd");
    }

    #[tokio::test]
    async fn a_server_that_ignores_ranges_is_refused() {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200).set_body_bytes([0; 100]))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            source(&server).read(10..14).await,
            Err(ReaderError::Unavailable(_))
        ));
    }

    #[tokio::test]
    async fn a_short_answer_is_an_error_in_the_end() {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(part(b"ab"))
            .expect(3)
            .mount(&server)
            .await;
        assert!(source(&server).read(10..14).await.is_err());
    }
}

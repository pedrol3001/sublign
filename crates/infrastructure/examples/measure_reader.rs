//! Shows how much of a video is read to get at its subtitles.
//!
//! Serve a file with any web server that supports ranges on this computer, then:
//! `cargo run --example measure_reader -- http://127.0.0.1:8080/video.mkv SIZE`
#![expect(clippy::print_stdout, reason = "a command-line tool")]

use std::{error::Error, time::Duration};

use sublign_application::ports::{EmbeddedTrackReader, VideoLocation};
use sublign_domain::subtitle::Language;
use sublign_infrastructure::{
    http::{AllowedHosts, HttpClient},
    video::MatroskaTrackReader,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .without_time()
        .with_target(false)
        .init();
    let mut arguments = std::env::args().skip(1);
    let (Some(url), Some(size)) = (arguments.next(), arguments.next()) else {
        return Err("usage: measure_reader URL SIZE".into());
    };
    let video = VideoLocation::new(url, size.parse()?);
    let client = HttpClient::new(AllowedHosts::loopback(), Duration::from_mins(1))?;
    let reader = MatroskaTrackReader::new(client, 160 * 1024 * 1024);
    match reader.speech(&video).await {
        Ok(speech) => {
            let covered: u64 = speech
                .coverage()
                .iter()
                .map(|span| span.duration_millis())
                .sum();
            println!(
                "speech: {} passages in {} s",
                speech.speech().len(),
                covered / 1_000
            );
        }
        Err(error) => println!("speech: {error}"),
    }
    match reader.text(&video, &[Language::ENGLISH]).await {
        Ok(track) => println!(
            "text: {} cues, first: {:?}",
            track.cues().len(),
            track.cues()[0]
        ),
        Err(error) => println!("text: {error}"),
    }
    Ok(())
}

//! `GET …/federates/{h}/performance` (docs/ADMIN-API.md, 3.5): rates, callback response times and queue
//! times over 1, 10 and 60 seconds, measured by a sampler that reads the statistics of the session layer
//! once a second, and two indicators.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use microrti_admin_proto::v1;
use microrti_fedpro::{ServerHandle, SessionId, SessionInfo, SessionPhase};
use tokio::sync::watch;

/// Samples kept per session: one a second, a minute and one more.
const SAMPLES: usize = 61;

/// Callbacks waiting beyond which the performance indicator warns.
pub(crate) const WAITING_LIMIT: u64 = 1000;

/// Mean time in queue over 10 s beyond which the performance indicator warns.
pub(crate) const QUEUE_LIMIT: Duration = Duration::from_secs(1);

/// What the sampler read of one session at one instant.
#[derive(Clone, Copy, Debug)]
struct Sample {
    at: Instant,
    calls: u64,
    callbacks: u64,
    responses: u64,
    response_total: Duration,
    queued: u64,
    queue_total: Duration,
    /// The largest times since the sample before.
    response_peak: Duration,
    queue_peak: Duration,
}

/// The samples of every session.
#[derive(Default)]
pub(crate) struct Performance {
    sessions: Mutex<BTreeMap<SessionId, VecDeque<Sample>>>,
}

impl Performance {
    /// Takes one sample of every session; forgets the sessions that are gone.
    pub(crate) fn sample(&self, handle: &ServerHandle) {
        let now = Instant::now();
        let peaks: BTreeMap<SessionId, (Duration, Duration)> = handle
            .take_peaks()
            .into_iter()
            .map(|peak| (peak.session, (peak.callback_response_time, peak.queue_time)))
            .collect();
        let infos = handle.session_infos();
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions.retain(|session, _| infos.iter().any(|info| info.id == *session));
        for info in infos {
            let (response_peak, queue_peak) = peaks.get(&info.id).copied().unwrap_or_default();
            let sample = Sample {
                at: now,
                calls: info.counters.calls,
                callbacks: info.counters.callbacks,
                responses: info.callback_response_time.count,
                response_total: info.callback_response_time.total,
                queued: info.queue_time.count,
                queue_total: info.queue_time.total,
                response_peak,
                queue_peak,
            };
            let samples = sessions.entry(info.id).or_default();
            if samples.len() == SAMPLES {
                samples.pop_front();
            }
            samples.push_back(sample);
        }
    }

    /// The windows of one session, from its samples; zeros before the first sample.
    pub(crate) fn windows(&self, session: SessionId) -> Vec<v1::PerformanceWindow> {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let samples = sessions.get(&session);
        [1, 10, 60]
            .into_iter()
            .map(|seconds| {
                let measured =
                    samples.map_or_else(v1::PerformanceWindow::default, |samples| window(samples, seconds));
                v1::PerformanceWindow { seconds: seconds as u32, ..measured }
            })
            .collect()
    }

    /// The load of a federate: what its session did over the last 10 seconds, and how it is now.
    pub(crate) fn load(
        &self,
        handle: u32,
        session: Option<SessionId>,
        info: Option<&SessionInfo>,
    ) -> v1::FederateLoad {
        let measured = session.map(|session| {
            let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            sessions.get(&session).map_or_else(v1::PerformanceWindow::default, |samples| window(samples, 10))
        });
        let measured = measured.unwrap_or_default();
        let queue_mean = session.and_then(|session| self.queue_mean_10s(session));
        v1::FederateLoad {
            handle,
            calls_per_second: measured.calls_per_second,
            callbacks_per_second: measured.callbacks_per_second,
            callback_response_ms_avg: measured.callback_response_ms_avg,
            callbacks_waiting: info.map(|info| info.queue.callbacks_waiting),
            status: Some(status(info, queue_mean)),
        }
    }

    /// The mean time in queue over the last 10 seconds, when something was queued.
    pub(crate) fn queue_mean_10s(&self, session: SessionId) -> Option<Duration> {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let samples = sessions.get(&session)?;
        let (first, last) = bounds(samples, 10)?;
        let count = last.queued.checked_sub(first.queued).filter(|count| *count > 0)?;
        Some(last.queue_total.saturating_sub(first.queue_total) / u32::try_from(count).unwrap_or(u32::MAX))
    }
}

/// The newest sample and the one `seconds` before it (or the oldest kept).
fn bounds(samples: &VecDeque<Sample>, seconds: u64) -> Option<(&Sample, &Sample)> {
    let last = samples.back()?;
    let since = last.at.checked_sub(Duration::from_secs(seconds));
    let first = samples
        .iter()
        .find(|sample| since.is_none_or(|since| sample.at >= since))
        .filter(|sample| sample.at < last.at)
        .or_else(|| samples.iter().rev().nth(1))?;
    Some((first, last))
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// `value` rounded to `decimals` places. The measures carry no more than that: a rate over a window of
/// samples taken once a second, a time to the microsecond.
pub(crate) fn rounded(value: f64, decimals: i32) -> f64 {
    let scale = 10_f64.powi(decimals);
    (value * scale).round() / scale
}

/// A rate per second, to the hundredth.
fn per_second(value: f64) -> f64 {
    rounded(value, 2)
}

/// A duration in milliseconds, to the microsecond.
fn shown_ms(duration: Duration) -> f64 {
    rounded(milliseconds(duration), 3)
}

fn window(samples: &VecDeque<Sample>, seconds: u64) -> v1::PerformanceWindow {
    let Some((first, last)) = bounds(samples, seconds) else { return v1::PerformanceWindow::default() };
    let elapsed = last.at.duration_since(first.at).as_secs_f64();
    let rate = |to: u64, from: u64| {
        if elapsed > 0.0 { per_second(to.saturating_sub(from) as f64 / elapsed) } else { 0.0 }
    };
    let mean = |count: u64, total: Duration| {
        u32::try_from(count).ok().filter(|count| *count > 0).map(|count| shown_ms(total / count))
    };
    // The peaks of the samples after the first cover the window.
    let in_window = samples.iter().filter(|sample| sample.at > first.at);
    let (response_max, queue_max) = in_window
        .fold((Duration::ZERO, Duration::ZERO), |(response, queue), sample| {
            (response.max(sample.response_peak), queue.max(sample.queue_peak))
        });
    let responses = last.responses.saturating_sub(first.responses);
    let queued = last.queued.saturating_sub(first.queued);
    v1::PerformanceWindow {
        seconds: u32::try_from(seconds).unwrap_or(u32::MAX),
        calls_per_second: rate(last.calls, first.calls),
        callbacks_per_second: rate(last.callbacks, first.callbacks),
        callback_response_ms_avg: mean(responses, last.response_total.saturating_sub(first.response_total)),
        callback_response_ms_max: (responses > 0).then(|| shown_ms(response_max)),
        queue_ms_avg: mean(queued, last.queue_total.saturating_sub(first.queue_total)),
        queue_ms_max: (queued > 0).then(|| shown_ms(queue_max)),
    }
}

/// The two indicators: the connection (`ok` or `inactive`) and the performance (`ok` or `warn`, with why).
pub(crate) fn status(info: Option<&SessionInfo>, queue_mean: Option<Duration>) -> v1::PerformanceStatus {
    use v1::performance_status::Connection;
    let connection = match info.map(|info| info.phase) {
        Some(SessionPhase::Active) => Connection::Ok,
        _ => Connection::Inactive,
    };
    let waiting = info.map_or(0, |info| info.queue.callbacks_waiting);
    let reason = if waiting > WAITING_LIMIT {
        Some(format!("{waiting} callbacks wait to be sent (more than {WAITING_LIMIT})"))
    } else {
        queue_mean.filter(|mean| *mean > QUEUE_LIMIT).map(|mean| {
            format!("callbacks waited {:.0} ms on average over 10 s (more than 1 s)", milliseconds(mean))
        })
    };
    let performance = if reason.is_some() { v1::PerformanceLevel::Warn } else { v1::PerformanceLevel::Ok };
    v1::PerformanceStatus { connection: connection.into(), performance: performance.into(), reason }
}

/// Samples every session once a second until the server stops.
pub(crate) async fn sampler(
    performance: Arc<Performance>,
    handle: ServerHandle,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = ticks.tick() => {}
        }
        let (performance, handle) = (Arc::clone(&performance), handle.clone());
        let _ = tokio::task::spawn_blocking(move || performance.sample(&handle)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: Instant, seconds: u64, calls: u64, queued: u64, queue_ms: u64, peak_ms: u64) -> Sample {
        Sample {
            at: at + Duration::from_secs(seconds),
            calls,
            callbacks: calls * 2,
            responses: queued,
            response_total: Duration::from_millis(queue_ms / 2),
            queued,
            queue_total: Duration::from_millis(queue_ms),
            response_peak: Duration::from_millis(peak_ms / 2),
            queue_peak: Duration::from_millis(peak_ms),
        }
    }

    #[test]
    fn windows_are_differences_of_samples() {
        let start = Instant::now();
        let samples: VecDeque<Sample> = (0..=20)
            .map(|second| {
                sample(
                    start,
                    second,
                    second * 10,
                    second * 4,
                    second * 40,
                    if second == 15 { 90 } else { 10 },
                )
            })
            .collect();
        let one = window(&samples, 1);
        assert_eq!(one.calls_per_second, 10.0);
        assert_eq!(one.callbacks_per_second, 20.0);
        assert_eq!(one.queue_ms_avg, Some(10.0));
        assert_eq!(one.queue_ms_max, Some(10.0));
        let ten = window(&samples, 10);
        assert_eq!(ten.queue_ms_max, Some(90.0), "the peak of second 15 is in the last 10 s");
        assert_eq!(ten.callback_response_ms_avg, Some(5.0));
        let sixty = window(&samples, 60);
        assert_eq!(sixty.calls_per_second, 10.0, "from the oldest sample kept");
        assert_eq!(
            window(&VecDeque::from([samples[0]]), 1),
            v1::PerformanceWindow { seconds: 0, ..Default::default() },
            "one sample says nothing yet"
        );
        let idle: VecDeque<Sample> = (0..3).map(|second| sample(start, second, 5, 2, 8, 0)).collect();
        assert_eq!(window(&idle, 1).queue_ms_avg, None, "nothing queued in the window");
        // ProtoJSON: a window without measure has no averages, and its rates are written all the same.
        let empty =
            serde_json::to_value(v1::PerformanceWindow { seconds: 10, ..Default::default() }).unwrap();
        assert_eq!(
            empty,
            serde_json::json!({"seconds": 10, "calls_per_second": 0.0, "callbacks_per_second": 0.0})
        );
    }

    #[test]
    fn measures_carry_no_more_digits_than_they_mean() {
        let start = Instant::now();
        // 7 calls in 3 s, a mean of 1/3 ms: 2.333... per second and 0.333... ms before rounding.
        let mut samples = VecDeque::new();
        for (seconds, calls, queued, queue_total) in [(0, 0, 0, 0), (3, 7, 3, 1)] {
            samples.push_back(Sample {
                at: start + Duration::from_secs(seconds),
                calls,
                callbacks: calls,
                responses: queued,
                response_total: Duration::from_millis(queue_total),
                queued,
                queue_total: Duration::from_millis(queue_total),
                response_peak: Duration::from_nanos(1_234_567),
                queue_peak: Duration::from_nanos(1_234_567),
            });
        }
        let three = window(&samples, 10);
        assert_eq!(three.calls_per_second, 2.33);
        assert_eq!(three.callbacks_per_second, 2.33);
        assert_eq!(three.queue_ms_avg, Some(0.333));
        assert_eq!(three.callback_response_ms_avg, Some(0.333));
        assert_eq!(three.queue_ms_max, Some(1.235));
        assert_eq!(three.callback_response_ms_max, Some(1.235));
        let json = serde_json::to_value(three).unwrap();
        assert_eq!(json["calls_per_second"].to_string(), "2.33", "the JSON text too");
        assert_eq!(rounded(0.1 + 0.2, 3).to_string(), "0.3");
    }

    #[test]
    fn the_indicators_warn_on_a_long_queue() {
        let json = |status: v1::PerformanceStatus| serde_json::to_value(status).unwrap();
        assert_eq!(json(status(None, None))["connection"], "inactive");
        let slow = json(status(None, Some(Duration::from_millis(1500))));
        assert_eq!(slow["performance"], "warn");
        assert!(slow["reason"].as_str().is_some_and(|reason| reason.contains("1500 ms")), "{slow}");
        let fine = json(status(None, Some(Duration::from_millis(500))));
        assert_eq!(fine["performance"], "ok");
        assert_eq!(fine.get("reason"), None, "no reason when all is well");
    }
}

//! The sensors page: each sensor's newest readings, then a chart of each
//! measure over a period, every nick in the channel together, with a table
//! of each sensor's last reading and its lowest, mean and highest over the
//! period, and, in the review, CSV downloads of it. Faulty readings are left
//! out of all of them, and flagged unless the address says `faults=hide`.
//!
//! A period is a rolling one or a calendar one. Rolling periods, the hour,
//! 24 or 72 hours, or 7, 30 or 365 days, end with the newest reading, so a
//! chart never ends in time without readings; the address's `end` is a time
//! to end at instead, and `around` a time to be around. Calendar periods are
//! a day, week, month or year, or everything; the address's `at` is a date
//! in the one to show, and without it, the one holding the newest reading.
//! The page opens on the past 24 hours.
//!
//! A period can be compared with up to `MAX_COMPARED` of the periods before
//! it, as the address's `compare` counts them: each is drawn over the
//! charts as a dashed line, moved along to start where the period does, and
//! listed in the tables with how the period differs from it. Everything has
//! no period before it.
//!
//! Charts zoom in a step at a time: rolling periods to the next shorter one
//! around the time clicked, down to an hour, and calendar periods from
//! everything to a year, a month, a week and a day, with breadcrumbs to zoom
//! back out. A fault mark opens a close-up: the two hours around it, every
//! reading on its own, with its faulty readings listed and, in the review,
//! linked to their lines in the history.
//!
//! On the live site, a sensor's newest readings turn yellow when it has
//! posted none for over a minute, and red after five, saying for how long,
//! so a sensor that has stopped is seen at once. The script keeps this up
//! to date between reloads.
//!
//! The live site serves these pages and nothing else, without the
//! downloads, with the newest period at `/` too. Showing the newest period,
//! its page reloads itself every `FOLLOW_SECONDS` to show new readings.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use maud::{Markup, html};
use serde::Deserialize;

use super::chart::{self, Compared, Options, measure_name, sensor_name, slot, slot_among};
use super::layout::{self, number, url_encode};
use super::pages::utc_offset;
use super::{App, Flash, PageError, PageResult, Site, filled, internal, site, with_db, zone_name};
use crate::faults::Reason;
use crate::graphs::{
    self, CLOSE_UP_SIDE, DAY, Graph, MINUTE, Measure, Period, Range, date_of, decimal,
    measure_rank, midnight, time_text,
};
use crate::readings::{self, HOUR, Offsets};

/// How often the live site's page of the newest period reloads, about as
/// often as the greenhouse posts.
const FOLLOW_SECONDS: u32 = 30;

/// The pages of both sites.
fn pages() -> Router<App> {
    Router::new()
        .route("/sensors", get(sensors_page))
        .route("/sensors/close-up", get(close_up_page))
}

/// The review's pages, and its CSV downloads.
pub(super) fn routes() -> Router<App> {
    pages().route("/sensors.csv", get(download))
}

/// The live site's pages: no downloads, and the newest period at `/` too.
pub(super) fn live_routes() -> Router<App> {
    pages().route("/", get(sensors_page))
}

/// The range one step in from another: the next shorter rolling range, down
/// to an hour, or the next calendar range, down to a day. `None` from the
/// last step.
fn zoom_in(range: Range) -> Option<Range> {
    match range {
        Range::Days365 => Some(Range::Days30),
        Range::Days30 => Some(Range::Days7),
        Range::Days7 => Some(Range::Hours72),
        Range::Hours72 => Some(Range::Hours24),
        Range::Hours24 => Some(Range::Hour),
        Range::Hour => None,
        Range::All => Some(Range::Year),
        Range::Year => Some(Range::Month),
        Range::Month => Some(Range::Week),
        Range::Week => Some(Range::Day),
        Range::Day => None,
    }
}

/// A time, as the logs show times, for an address: `2026-11-03T13:47:13`.
fn time_param(at: i64) -> String {
    DateTime::from_timestamp_millis(at)
        .unwrap_or_default()
        .naive_utc()
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

/// The time an address gives, as `time_param` writes it, if it is one.
fn parse_time(text: &str) -> Option<i64> {
    let at = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S").ok()?;
    Some(at.and_utc().timestamp_millis())
}

/// The address of a close-up around a time, as the logs show times.
fn close_up_href(channel: &str, at: i64) -> String {
    format!(
        "/sensors/close-up?channel={}&at={}",
        url_encode(channel),
        time_param(at)
    )
}

/// The page's heading, whichever channel it shows.
const HEADING: &str = "Greenhouse Sensors";

/// What the page is, and why, for people new to the live site.
fn introduction(site: Site) -> Markup {
    html! {
        @if site == Site::Live {
            p.lead {
                "Live temperature and humidity from the Wildland Ecotech greenhouse, updated "
                "every 30 seconds."
            }
            p.intro {
                "The greenhouse is the prototype for testing our sensors. This is the first "
                "step towards building a restoration-scale sensor network."
            }
        }
    }
}

/// The time zone the page's times are in: the live site's, by name, such as
/// `Mountain Time`, or the logs' offset at a time, such as `UTC-7`.
fn zone_text(offsets: &Offsets, local: i64) -> String {
    zone_name().unwrap_or_else(|| {
        // Near enough to the time itself, which the offset would give.
        utc_offset(offsets.minutes_at(local))
    })
}

/// A count of faulty readings, such as `1 faulty reading`.
fn faulty_readings(count: usize) -> String {
    format!(
        "{} faulty reading{}",
        number(count as i64),
        if count == 1 { "" } else { "s" }
    )
}

/// A rolling range in words, such as `hour` or `24 hours`.
fn rolling_words(range: Range) -> String {
    range.label().to_lowercase()
}

/// A period's short name for the breadcrumbs, such as `2025`, `June 2025`,
/// `Week of June 9` or `Wednesday, June 11`.
fn crumb_name(period: &Period) -> String {
    let first = period.first_day();
    match period.range {
        Range::All => "All".to_string(),
        Range::Year => first.format("%Y").to_string(),
        Range::Month => first.format("%B %Y").to_string(),
        Range::Week => format!("Week of {}", first.format("%B %-d")),
        Range::Day => first.format("%A, %B %-d").to_string(),
        // Rolling periods have no breadcrumbs.
        _ => period_name(period),
    }
}

/// The way back out from a range to everything, through each period
/// holding `date`: links to each wider one, then `current`, unlinked.
fn crumbs(view: View<'_>, date: NaiveDate, shown: &Shown, current: &str) -> Markup {
    const STEPS: [Range; 5] = [
        Range::All,
        Range::Year,
        Range::Month,
        Range::Week,
        Range::Day,
    ];
    // Wider than what is shown: every step for a close-up.
    let wider: Vec<Range> = STEPS
        .into_iter()
        .take_while(|&range| !current.is_empty() || range != view.range)
        .collect();
    html! {
        nav.crumbs aria-label="Zoom" {
            @for range in wider {
                @let period = Period::containing(range, date, shown.first, shown.last);
                a href=(view.with_range(range).at(Some(date)).href()) { (crumb_name(&period)) }
                span.muted aria-hidden="true" { " › " }
            }
            span aria-current="page" {
                @if current.is_empty() {
                    (crumb_name(&shown.period))
                } @else {
                    (current)
                }
            }
        }
    }
}

/// The most earlier periods a period is compared with: a week of days, and
/// as many lines as a chart stays readable with.
const MAX_COMPARED: usize = 7;

/// The range shown when the address names none.
const DEFAULT_RANGE: Range = Range::Hours24;

#[derive(Default, Deserialize)]
struct GraphQuery {
    channel: Option<String>,
    /// A range's name, such as `week`.
    range: Option<String>,
    /// A date in the calendar period to show, as `YYYY-MM-DD`.
    at: Option<String>,
    /// When the rolling period to show ends, as the logs show times, such
    /// as `2026-11-03T13:47:13`.
    end: Option<String>,
    /// A time for the rolling period to be around, written the same way.
    around: Option<String>,
    /// How many earlier periods to compare with.
    compare: Option<String>,
    /// For a download: `shown`, `hours` or `readings`.
    points: Option<String>,
    /// `hide` to hide faulty readings.
    faults: Option<String>,
}

impl GraphQuery {
    fn range(&self) -> Range {
        filled(&self.range)
            .and_then(Range::parse)
            .unwrap_or(DEFAULT_RANGE)
    }

    /// Whether to flag faulty readings.
    fn faults(&self) -> bool {
        filled(&self.faults) != Some("hide")
    }

    /// The date asked for, if it is one.
    fn at(&self) -> Option<NaiveDate> {
        filled(&self.at).and_then(|at| NaiveDate::parse_from_str(at, "%Y-%m-%d").ok())
    }

    /// How many earlier periods to compare with, `MAX_COMPARED` at most.
    fn compare(&self) -> usize {
        filled(&self.compare)
            .and_then(|count| count.parse::<usize>().ok())
            .unwrap_or(0)
            .min(MAX_COMPARED)
    }

    /// The end asked for, if it is a time.
    fn end(&self) -> Option<i64> {
        filled(&self.end).and_then(parse_time)
    }

    /// The time to be around, if it is one.
    fn around(&self) -> Option<i64> {
        filled(&self.around).and_then(parse_time)
    }
}

/// What a page or download shows: the channel's period, and how far its
/// readings go.
struct Shown {
    channel: String,
    period: Period,
    /// The date asked for, kept within the readings, or the newest.
    date: NaiveDate,
    /// The first and newest reading, as the logs show times.
    first: i64,
    last: i64,
    /// The time zone its times are in, such as `Mountain Time` or `UTC-7`.
    zone: String,
    compare: Compare,
}

/// The earlier periods a period is compared with.
#[derive(Default)]
struct Compare {
    /// How many there are to compare with, `MAX_COMPARED` at most.
    offered: usize,
    /// Those compared with, the latest first.
    graphs: Vec<Compared>,
}

/// The periods before one that have readings, the latest first,
/// `MAX_COMPARED` at most: rolling periods each end where the next starts,
/// and calendar periods are the days, weeks, months or years before.
fn earlier_periods(period: &Period, first: i64, last: i64) -> Vec<Period> {
    let mut periods = Vec::new();
    let mut current = *period;
    while periods.len() < MAX_COMPARED {
        let earlier = match current.range.span() {
            Some(span) => current.earlier_end(first).map(|end| Period {
                range: current.range,
                start: end - span,
                end,
            }),
            None => current
                .earlier(first)
                .map(|date| Period::containing(current.range, date, first, last)),
        };
        let Some(earlier) = earlier else { break };
        periods.push(earlier);
        current = earlier;
    }
    periods
}

/// How much earlier a rolling period is, such as `1 day earlier` or `2
/// hours earlier`.
fn earlier_words(ms: i64) -> String {
    let (count, unit) = if ms % DAY == 0 {
        (ms / DAY, "day")
    } else {
        (ms / HOUR, "hour")
    };
    format!(
        "{count} {unit}{} earlier",
        if count == 1 { "" } else { "s" }
    )
}

/// The `count` periods before the one shown, as graphs with points as long
/// as its own, each with what it is and how far to move it along. A period
/// longer than the one shown, such as the month before a shorter month, is
/// cut to its length.
fn compared(
    conn: &rusqlite::Connection,
    shown: &Shown,
    graph: &Graph,
    offsets: &Offsets,
    count: usize,
) -> Result<Vec<Compared>, PageError> {
    let period = &shown.period;
    let length = period.end - period.start;
    let mut graphs = Vec::new();
    for earlier in earlier_periods(period, shown.first, shown.last)
        .into_iter()
        .take(count)
    {
        let label = match period.range.span() {
            Some(_) => earlier_words(period.start - earlier.start),
            None => period_name(&earlier),
        };
        let cut = Period {
            end: earlier.end.min(earlier.start + length),
            ..earlier
        };
        let built = Graph::build(conn, &shown.channel, &cut, offsets, Some(graph.point_size))
            .map_err(internal)?;
        if let Some(built) = built {
            graphs.push(Compared {
                label,
                shift: period.start - earlier.start,
                graph: built,
            });
        }
    }
    Ok(graphs)
}

/// The period the address asks for, kept within the readings. A rolling
/// one ends where the address says, is around the time it gives, or ends
/// with the day it names, and otherwise ends with the newest reading. A
/// calendar one holds the address's date, or the day its `end` falls on,
/// and otherwise the newest reading. `None` when there are no readings.
fn shown(
    conn: &rusqlite::Connection,
    query: &GraphQuery,
    offsets: &Offsets,
) -> Result<Option<Shown>, PageError> {
    let channels = graphs::channels(conn).map_err(internal)?;
    let Some(channel) = pick_channel(&channels, filled(&query.channel)) else {
        return Ok(None);
    };
    let Some((first, last)) = graphs::readings_extent(conn, &channel, offsets).map_err(internal)?
    else {
        return Ok(None);
    };
    let range = query.range();
    let Some(span) = range.span() else {
        let date = query
            .at()
            .or(query.end().map(|end| date_of(end - 1)))
            .unwrap_or(date_of(last))
            .clamp(date_of(first), date_of(last));
        return Ok(Some(Shown {
            channel,
            period: Period::containing(range, date, first, last),
            date,
            first,
            last,
            zone: zone_text(offsets, last),
            compare: Compare::default(),
        }));
    };
    let newest = Period::newest(range, last);
    let asked = query
        .end()
        .or(query.around().map(|at| at + span / 2))
        .or(query.at().map(|date| midnight(date) + DAY));
    let period = match asked {
        // Never before the first reading, nor past the newest.
        Some(end) => Period::ending(range, end.clamp(first + 1, newest.end)),
        None => newest,
    };
    Ok(Some(Shown {
        channel,
        period,
        date: date_of(period.end - 1).clamp(date_of(first), date_of(last)),
        first,
        last,
        zone: zone_text(offsets, last),
        compare: Compare::default(),
    }))
}

/// The channel asked for, ignoring case, or the first with readings.
fn pick_channel(channels: &[String], asked: Option<&str>) -> Option<String> {
    asked
        .and_then(|asked| {
            channels
                .iter()
                .find(|channel| channel.eq_ignore_ascii_case(asked))
        })
        .or(channels.first())
        .cloned()
}

/// What the page shows: a channel over the calendar period of a range
/// holding a date, or the rolling one ending at a time, or the newest,
/// flagging faulty readings or not. Links keep what they do not change.
#[derive(Clone, Copy)]
struct View<'a> {
    channel: &'a str,
    range: Range,
    /// A date in the calendar period; `None` for the newest.
    at: Option<NaiveDate>,
    /// When the rolling period ends; `None` for the newest.
    end: Option<i64>,
    faults: bool,
    /// How many earlier periods it is compared with.
    compare: usize,
}

impl View<'_> {
    /// The query for this view, after `?`.
    fn query(&self) -> String {
        let mut query = format!(
            "channel={}&range={}",
            url_encode(self.channel),
            self.range.name()
        );
        match (self.range.span(), self.at, self.end) {
            (None, Some(at), _) => query.push_str(&format!("&at={at}")),
            (Some(_), _, Some(end)) => query.push_str(&format!("&end={}", time_param(end))),
            _ => {}
        }
        if !self.faults {
            query.push_str("&faults=hide");
        }
        if self.compare > 0 && self.range != Range::All {
            query.push_str(&format!("&compare={}", self.compare));
        }
        query
    }

    /// The address of the page.
    fn href(&self) -> String {
        format!("/sensors?{}", self.query())
    }

    /// The address of a download.
    fn csv_href(&self, points: &str) -> String {
        format!("/sensors.csv?{}&points={points}", self.query())
    }

    /// Another range at the same time: a rolling one ends where this one
    /// does, or with this one's day, and a calendar one holds this one's
    /// date, or the day this one ends on.
    fn with_range(self, range: Range) -> Self {
        let (at, end) = match range.span() {
            Some(_) => (None, self.end.or(self.at.map(|at| midnight(at) + DAY))),
            None => (self.at.or(self.end.map(|end| date_of(end - 1))), None),
        };
        View {
            range,
            at,
            end,
            ..self
        }
    }

    /// The rolling period ending at a time, or the newest.
    fn ending(self, end: Option<i64>) -> Self {
        View {
            at: None,
            end,
            ..self
        }
    }

    /// The address of the rolling period of a range around a time.
    fn around_href(self, range: Range, at: i64) -> String {
        let view = View {
            range,
            at: None,
            end: None,
            ..self
        };
        format!("{}&around={}", view.href(), time_param(at))
    }

    fn with_faults(self, faults: bool) -> Self {
        View { faults, ..self }
    }

    fn with_compare(self, compare: usize) -> Self {
        View { compare, ..self }
    }

    fn at(self, at: Option<NaiveDate>) -> Self {
        View {
            at,
            end: None,
            ..self
        }
    }
}

/// What the period shown is: a rolling period ending with the newest
/// reading is `Past hour` or `Past 24 hours`, and any other as
/// `period_name` has it.
fn shown_name(shown: &Shown) -> String {
    let period = &shown.period;
    if period.range.span().is_some() && period.end > shown.last {
        format!("Past {}", rolling_words(period.range))
    } else {
        period_name(period)
    }
}

/// What a period is, such as `Thursday, November 5, 2026`, `Week of
/// November 2, 2026`, `November 2026` or `2026`, or for a rolling one, `24
/// hours ending 2026-11-05 13:42`.
fn period_name(period: &Period) -> String {
    let first = period.first_day();
    match period.range {
        Range::Hour
        | Range::Hours24
        | Range::Hours72
        | Range::Days7
        | Range::Days30
        | Range::Days365 => format!(
            "{} ending {}",
            period.range.label(),
            time_text(period.end, false)
        ),
        Range::Day => first.format("%A, %B %-d, %Y").to_string(),
        Range::Week => format!("Week of {}", first.format("%B %-d, %Y")),
        Range::Month => first.format("%B %Y").to_string(),
        Range::Year => first.format("%Y").to_string(),
        Range::All => format!(
            "Everything, {} to {}",
            date_of(period.start),
            date_of(period.end - 1)
        ),
    }
}

async fn sensors_page(
    State(app): State<App>,
    Query(query): Query<GraphQuery>,
    Query(flash): Query<Flash>,
) -> PageResult {
    with_db(&app, move |conn| {
        let channels = graphs::channels(conn).map_err(internal)?;
        let offsets = Offsets::load(conn).map_err(internal)?;
        let Some(mut shown) = shown(conn, &query, &offsets)? else {
            return Ok(layout::page(
                HEADING,
                &flash,
                page(site(), &channels, None, None, &Newest::default()),
            ));
        };
        let newest = newest(conn, &shown.channel, &offsets, now())?;
        let graph =
            Graph::build(conn, &shown.channel, &shown.period, &offsets, None).map_err(internal)?;
        shown.compare.offered = earlier_periods(&shown.period, shown.first, shown.last).len();
        if let Some(graph) = &graph {
            shown.compare.graphs = compared(conn, &shown, graph, &offsets, query.compare())?;
        }
        let title = format!("{HEADING}: {}", shown_name(&shown));
        let body = page(
            site(),
            &channels,
            Some((&shown, query.at(), query.faults())),
            graph.as_ref(),
            &newest,
        );
        // The live site follows new readings while they would show.
        if site() == Site::Live && shown.period.end > shown.last {
            Ok(layout::following_page(&title, &flash, body, FOLLOW_SECONDS))
        } else {
            Ok(layout::page(&title, &flash, body))
        }
    })
    .await
}

/// Now, in milliseconds since 1970 UTC.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// Each sensor's newest readings in a channel, faulty ones left out.
#[derive(Default)]
struct Newest {
    /// When the page was built, in milliseconds since 1970 UTC, to say how
    /// long ago the readings are.
    now: i64,
    /// Sorted, as graphs list sensors, so their colors match.
    sensors: Vec<NewestSensor>,
}

struct NewestSensor {
    sensor: String,
    /// The newest of its readings, in milliseconds since 1970 UTC, and as
    /// the logs show times.
    at: i64,
    local: String,
    /// Each measure's newest value, temperature first.
    values: Vec<(String, f64)>,
}

/// The newest reading of each sensor's measures, of every nick together.
fn newest(
    conn: &rusqlite::Connection,
    channel: &str,
    offsets: &Offsets,
    now: i64,
) -> Result<Newest, PageError> {
    let mut found: BTreeMap<(String, String), (i64, f64)> = BTreeMap::new();
    for series in readings::series(conn).map_err(internal)? {
        if !series.channel.eq_ignore_ascii_case(channel) {
            continue;
        }
        if let (Some(at), Some(value)) = (series.last, series.latest) {
            let newest = found
                .entry((series.sensor, series.measure))
                .or_insert((at, value));
            if at > newest.0 {
                *newest = (at, value);
            }
        }
    }
    let mut sensors: Vec<NewestSensor> = Vec::new();
    for ((sensor, measure), (at, value)) in found {
        match sensors.last_mut() {
            Some(last) if last.sensor == sensor => {
                last.at = last.at.max(at);
                last.values.push((measure, value));
            }
            _ => sensors.push(NewestSensor {
                sensor,
                at,
                local: String::new(),
                values: vec![(measure, value)],
            }),
        }
    }
    for sensor in &mut sensors {
        sensor
            .values
            .sort_by_key(|(measure, _)| measure_rank(measure).0);
        sensor.local = offsets
            .local(sensor.at)
            .map(|at| at.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
    }
    Ok(Newest { now, sensors })
}

/// How long before `now` a time was, such as `just now`, `3 minutes ago`,
/// `5 hours ago` or `2 days ago`.
fn ago(now: i64, at: i64) -> String {
    match whole_units(now - at) {
        (0, _) => "just now".to_string(),
        (1, unit) => format!("1 {unit} ago"),
        (count, unit) => format!("{count} {unit}s ago"),
    }
}

/// A length of time in whole minutes, or hours from one hour, or days from
/// two days, with the unit's name.
fn whole_units(ms: i64) -> (i64, &'static str) {
    let minutes = ms.max(0) / MINUTE;
    if minutes < 60 {
        (minutes, "minute")
    } else if minutes < 48 * 60 {
        (minutes / 60, "hour")
    } else {
        (minutes / (24 * 60), "day")
    }
}

/// How long the live site waits for a sensor's next reading before it
/// warns, in yellow, and before it takes the sensor to have stopped, in
/// red. Sensors post every 30 seconds.
const LATE_AFTER: i64 = MINUTE;
const STOPPED_AFTER: i64 = 5 * MINUTE;

/// The class of a sensor's newest readings by their age: `late`, `stopped`,
/// or none while readings are arriving.
fn staleness(age: i64) -> Option<&'static str> {
    if age > STOPPED_AFTER {
        Some("stopped")
    } else if age > LATE_AFTER {
        Some("late")
    } else {
        None
    }
}

/// How long a sensor on the live site has been silent, such as `No readings
/// for 3 minutes`, or `just now` while readings are arriving. The script's
/// `silence` says the same.
fn silence(age: i64) -> String {
    if age <= LATE_AFTER {
        return "just now".to_string();
    }
    match whole_units(age) {
        (1, unit) => format!("No readings for 1 {unit}"),
        (count, unit) => format!("No readings for {count} {unit}s"),
    }
}

/// Each sensor's newest readings, with when they were taken.
fn newest_readings(newest: &Newest, site: Site) -> Markup {
    // Only the live site warns of silence: the review's logs are always old.
    let live = site == Site::Live;
    let names: Vec<String> = newest
        .sensors
        .iter()
        .map(|sensor| sensor.sensor.clone())
        .collect();
    html! {
        @if !newest.sensors.is_empty() {
            // The time the page was built and each sensor's newest reading,
            // for the script to keep the warnings up to date.
            section.newest aria-label="Newest readings" data-now=[live.then_some(newest.now)] {
                @for sensor in &newest.sensors {
                    @let age = newest.now - sensor.at;
                    @let stale = if live { staleness(age) } else { None };
                    div.newest-sensor.late[stale == Some("late")].stopped[stale == Some("stopped")]
                        data-at=[live.then_some(sensor.at)] {
                        // Underlined in the sensor's color.
                        div class=(format!("newest-name s{}", slot_among(&names, &sensor.sensor))) {
                            (sensor_name(&sensor.sensor))
                        }
                        div.newest-values {
                            @for (measure, value) in &sensor.values {
                                @let (name, unit) = measure_name(measure);
                                span title=(name) {
                                    strong { (decimal(*value)) }
                                    @if !unit.is_empty() { " " (unit) }
                                }
                            }
                        }
                        p.newest-time {
                            (sensor.local) " · "
                            span.newest-age {
                                @if live { (silence(age)) } @else { (ago(newest.now, sensor.at)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The page for a period: what is shown, the date the address asked for, if
/// any, and whether faulty readings are flagged, under the newest readings.
fn page(
    site: Site,
    channels: &[String],
    shown: Option<(&Shown, Option<NaiveDate>, bool)>,
    graph: Option<&Graph>,
    newest: &Newest,
) -> Markup {
    let Some((shown, at, faults)) = shown else {
        return html! {
            h1 { (HEADING) }
            (introduction(site))
            @match site {
                Site::Review => p {
                    "No readings yet. Run " code { "sensors analyze" }
                    " or Analyze now to import some."
                },
                Site::Live => p { "No readings yet. New readings appear here within seconds." },
            }
        };
    };
    let channel = shown.channel.as_str();
    let period = &shown.period;
    let holds_newest = period.end > shown.last;
    let rolling = period.range.span();
    let view = View {
        channel,
        range: period.range,
        at: if rolling.is_some() { None } else { at },
        end: (rolling.is_some() && !holds_newest).then_some(period.end),
        faults,
        compare: shown.compare.graphs.len(),
    };
    let zoom_to = zoom_in(period.range);
    // The next rolling period around a time, or the next calendar period
    // holding it.
    let zoom = |at: i64| match (zoom_to, rolling) {
        (Some(range), Some(_)) => view.around_href(range, at),
        _ => view
            .with_range(zoom_to.unwrap_or(Range::Day))
            .at(Some(date_of(at)))
            .href(),
    };
    let close_up = |at: i64| close_up_href(channel, at);
    let options = Options {
        faults: view.faults,
        zoom: zoom_to.map(|_| &zoom as &dyn Fn(i64) -> String),
        close_up: Some(&close_up),
        compared: &shown.compare.graphs,
    };
    let faulty: usize = graph
        .iter()
        .flat_map(|graph| &graph.measures)
        .flat_map(|measure| &measure.lines)
        .map(|line| line.faults.len())
        .sum();
    html! {
        h1 { (HEADING) }
        (introduction(site))
        (newest_readings(newest, site))
        div.filters {
            div.range-rows {
                div.range-row {
                    span.range-label id="ranges-past" { "Past" }
                    div.ranges role="group" aria-labelledby="ranges-past" {
                        @for each in Range::ROLLING {
                            a href=(view.with_range(each).href())
                                aria-current=[(each == view.range).then_some("page")] {
                                (each.label())
                            }
                        }
                    }
                }
                div.range-row {
                    span.range-label id="ranges-calendar" { "Calendar" }
                    div.ranges role="group" aria-labelledby="ranges-calendar" {
                        @for each in Range::CALENDAR {
                            a href=(view.with_range(each).href())
                                aria-current=[(each == view.range).then_some("page")] {
                                (each.label())
                            }
                        }
                    }
                }
                @if shown.compare.offered > 0 {
                    div.range-row {
                        span.range-label id="ranges-compare" { "Compare" }
                        div.ranges role="group" aria-labelledby="ranges-compare" {
                            a href=(view.with_compare(0).href())
                                aria-current=[(view.compare == 0).then_some("page")] { "Off" }
                            @for count in 1..=shown.compare.offered {
                                a href=(view.with_compare(count).href())
                                    aria-current=[(view.compare == count).then_some("page")]
                                    title=(compare_title(count)) {
                                    (count)
                                }
                            }
                        }
                        span.muted { "earlier periods" }
                    }
                }
            }
            @if channels.len() > 1 {
                form.inline method="get" action="/sensors" {
                    input type="hidden" name="range" value=(view.range.name());
                    @if let Some(at) = view.at {
                        input type="hidden" name="at" value=(at.to_string());
                    }
                    @if let Some(end) = view.end {
                        input type="hidden" name="end" value=(time_param(end));
                    }
                    @if !view.faults {
                        input type="hidden" name="faults" value="hide";
                    }
                    label {
                        "Channel "
                        select name="channel" {
                            @for each in channels {
                                option value=(each) selected[each == channel] { (each) }
                            }
                        }
                    }
                    button type="submit" { "Show" }
                }
            }
            @if rolling.is_some() {
                // One period's length at a time. The step that reaches the
                // newest reading opens the newest period, which follows new
                // readings.
                div.period role="group" aria-label="Period" {
                    @match period.earlier_end(shown.first) {
                        Some(end) => a href=(view.ending(Some(end)).href()) rel="prev" { "← Earlier" },
                        None => span.muted { "← Earlier" },
                    }
                    @match period.later_end(shown.last) {
                        Some(end) => {
                            @let end = (end <= shown.last).then_some(end);
                            a href=(view.ending(end).href()) rel="next" { "Later →" }
                        },
                        None => span.muted { "Later →" },
                    }
                    @if !holds_newest {
                        a href=(view.ending(None).href()) { "Newest" }
                    }
                }
            } @else if period.range != Range::All {
                div.period role="group" aria-label="Period" {
                    @match period.earlier(shown.first) {
                        Some(date) => a href=(view.at(Some(date)).href()) rel="prev" { "← Earlier" },
                        None => span.muted { "← Earlier" },
                    }
                    @match period.later(shown.last) {
                        Some(date) => a href=(view.at(Some(date)).href()) rel="next" { "Later →" },
                        None => span.muted { "Later →" },
                    }
                    @if !holds_newest {
                        a href=(view.at(None).href()) { "Newest" }
                    }
                }
            }
            @if faulty > 0 || !view.faults {
                p.fault-toggle {
                    @if view.faults {
                        span.fault-key {} " " (faulty_readings(faulty)) " left out, marked in red. "
                        a href=(view.with_faults(false).href()) { "Hide them" }
                    } @else {
                        "Faulty readings are hidden. "
                        a href=(view.with_faults(true).href()) { "Show them" }
                    }
                }
            }
        }
        @match graph {
            None => p { "No readings in this period." },
            Some(graph) => {
                @if rolling.is_none() {
                    (crumbs(view, shown.date, shown, ""))
                }
                h2.period-name { (shown_name(shown)) }
                p.lead {
                    (time_text(graph.start, false)) " to " (time_text(graph.end, false))
                    ", " (shown.zone)
                }
                p.note {
                    @if graph.point_size < MINUTE {
                        "Lines show every reading."
                    } @else {
                        "Lines show the average reading. Shaded bands show the lowest and "
                        "highest."
                    }
                    @if view.compare > 0 {
                        " Dashed lines show earlier periods, fainter the earlier they are."
                    }
                }
                @for measure in &graph.measures {
                    @let (name, unit) = measure_name(&measure.measure);
                    section.measure {
                        h2 {
                            (name)
                            @if !unit.is_empty() { " (" (unit) ")" }
                        }
                        (chart::chart(graph, measure, &options))
                        (summary(graph, measure, view.faults, &shown.compare.graphs))
                    }
                }
                // The live site, open to anyone, offers no downloads.
                @if site == Site::Review {
                    h2 { "Download" }
                    p {
                        "CSV files of this period: "
                        a href=(view.csv_href("shown")) download { "the points shown" }
                        ", "
                        a href=(view.csv_href("hours")) download { "hourly points" }
                        @if view.range.readings_downloadable() {
                            ", or "
                            a href=(view.csv_href("readings")) download { "every reading" }
                            "."
                        } @else {
                            ". Every reading can be downloaded for a month or less."
                        }
                    }
                    p.note {
                        "Point files leave faulty readings out. "
                        @if view.faults {
                            "Reading files mark them " code { "range" } " or " code { "spike" }
                            " in the last column."
                        } @else {
                            "So do reading files, while faulty readings are hidden."
                        }
                    }
                }
            }
        }
    }
}

/// What a count in the Compare links does, for its tooltip.
fn compare_title(count: usize) -> String {
    if count == 1 {
        "Compare with the period before".to_string()
    } else {
        format!("Compare with the {count} periods before")
    }
}

/// A difference with its sign, such as `+3.2`, `−1.5` or `0`.
fn signed(value: f64) -> String {
    let text = decimal(value.abs());
    if text == "0" {
        text
    } else if value > 0.0 {
        format!("+{text}")
    } else {
        format!("−{text}")
    }
}

/// Each sensor's latest reading, and its lowest, mean and highest over the
/// range: the chart's values without hovering. With `faults`, how many
/// faulty readings were left out. Under each sensor, the earlier periods it
/// is compared with, and how its average now differs from theirs.
fn summary(graph: &Graph, measure: &Measure, faults: bool, compared: &[Compared]) -> Markup {
    html! {
        div.scroll {
            table.summary {
                thead {
                    tr {
                        th { "Sensor" }
                        th.num title="The last reading in this period" { "Latest" }
                        th { "Time" }
                        th.num title="Over the period shown" { "Low" }
                        th.num title="Over the period shown" { "Average" }
                        th.num title="Over the period shown" { "High" }
                        @if !compared.is_empty() {
                            th.num title="The average now, less the earlier period's" { "Change" }
                        }
                        th.num title="Over the period shown" { "Readings" }
                        @if faults {
                            th.num title="Left out, over the period shown" { "Faulty" }
                        }
                    }
                }
                tbody {
                    @for line in &measure.lines {
                        @let range = line.summary();
                        tr {
                            td {
                                span class=(format!("line-key s{}", slot(graph, &line.sensor))) {}
                                " " (sensor_name(&line.sensor))
                            }
                            @match line.latest {
                                Some((at, value)) => {
                                    td.num { (decimal(value)) }
                                    td { (time_text(at, false)) }
                                },
                                None => {
                                    td.num { "-" }
                                    td { "-" }
                                },
                            }
                            @match &range {
                                Some(range) => {
                                    td.num { (decimal(range.low)) }
                                    td.num { (decimal(range.mean())) }
                                    td.num { (decimal(range.high)) }
                                    @if !compared.is_empty() { td.num {} }
                                    td.num { (number(range.readings)) }
                                },
                                None => {
                                    td.num { "-" }
                                    td.num { "-" }
                                    td.num { "-" }
                                    @if !compared.is_empty() { td.num {} }
                                    td.num { "0" }
                                },
                            }
                            @if faults {
                                td.num { (number(line.faults.len() as i64)) }
                            }
                        }
                        // Each earlier period under its sensor, with how the
                        // average now differs from its own.
                        @for (age, each) in compared.iter().enumerate() {
                            @let then = each
                                .line(&measure.measure, &line.sensor)
                                .and_then(|line| line.summary());
                            @let key = format!(
                                "line-key compared ago-{} s{}",
                                age + 1,
                                slot(graph, &line.sensor)
                            );
                            tr.compared {
                                td { span class=(key) {} " " (each.label) }
                                td.num {}
                                td {}
                                @match &then {
                                    Some(then) => {
                                        td.num { (decimal(then.low)) }
                                        td.num { (decimal(then.mean())) }
                                        td.num { (decimal(then.high)) }
                                        td.num {
                                            @if let Some(range) = &range {
                                                (signed(range.mean() - then.mean()))
                                            } @else {
                                                "-"
                                            }
                                        }
                                        td.num { (number(then.readings)) }
                                    },
                                    None => {
                                        td.num { "-" }
                                        td.num { "-" }
                                        td.num { "-" }
                                        td.num { "-" }
                                        td.num { "0" }
                                    },
                                }
                                @if faults { td.num {} }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Default, Deserialize)]
struct CloseUpQuery {
    channel: Option<String>,
    /// As the logs show times, such as `2026-11-03T13:47:13`.
    at: Option<String>,
}

impl CloseUpQuery {
    /// The time asked for, as the logs show times, if it is one.
    fn at(&self) -> Option<i64> {
        parse_time(filled(&self.at)?)
    }
}

async fn close_up_page(
    State(app): State<App>,
    Query(query): Query<CloseUpQuery>,
    Query(flash): Query<Flash>,
) -> PageResult {
    with_db(&app, move |conn| {
        let at = query.at().ok_or_else(|| {
            PageError::not_found("A close-up needs a time, such as at=2026-11-03T13:47:13.")
        })?;
        let offsets = Offsets::load(conn).map_err(internal)?;
        let graph_query = GraphQuery {
            channel: query.channel.clone(),
            range: Some(Range::Day.name().to_string()),
            at: Some(date_of(at).to_string()),
            ..GraphQuery::default()
        };
        let shown = shown(conn, &graph_query, &offsets)?
            .ok_or_else(|| PageError::not_found("There are no sensor readings yet."))?;
        let graph = Graph::close_up(conn, &shown.channel, at, &offsets)
            .map_err(internal)?
            .ok_or_else(|| PageError::not_found("There are no sensor readings yet."))?;
        let title = format!("{HEADING}: close-up of {}", time_text(at, true));
        Ok(layout::page(
            &title,
            &flash,
            close_up(site(), &shown, at, &graph),
        ))
    })
    .await
}

/// The two hours around a time, every reading on its own, and the faulty
/// readings in them, linked to their lines in the review's history.
fn close_up(site: Site, shown: &Shown, at: i64, graph: &Graph) -> Markup {
    let channel = shown.channel.as_str();
    let view = View {
        channel,
        range: Range::Day,
        at: Some(shown.date),
        end: None,
        faults: true,
        compare: 0,
    };
    let mut faults: Vec<(&str, &str, &graphs::Fault)> = graph
        .measures
        .iter()
        .flat_map(|measure| {
            measure.lines.iter().flat_map(move |line| {
                line.faults
                    .iter()
                    .map(move |fault| (measure.measure.as_str(), line.sensor.as_str(), fault))
            })
        })
        .collect();
    faults.sort_by_key(|(_, _, fault)| fault.at);
    let clock = |at: i64| {
        time_text(at, true)
            .get(11..)
            .unwrap_or_default()
            .to_string()
    };
    html! {
        h1 { (HEADING) }
        (crumbs(view, shown.date, shown, "Close-up"))
        h2.period-name {
            "Close-up of " (clock(at)) " on "
            (period_name(&Period::containing(Range::Day, shown.date, shown.first, shown.last)))
        }
        div.period role="group" aria-label="Close-up" {
            a href=(close_up_href(channel, at - CLOSE_UP_SIDE)) rel="prev" { "← An hour earlier" }
            a href=(close_up_href(channel, at + CLOSE_UP_SIDE)) rel="next" { "An hour later →" }
        }
        p.lead {
            "Every reading from " (clock(graph.start)) " to " (clock(graph.end)) ", "
            (shown.zone)
        }
        p.note { "Faulty readings are left out of the lines and shown in red." }
        @for measure in &graph.measures {
            @let (name, unit) = measure_name(&measure.measure);
            section.measure {
                h2 {
                    (name)
                    @if !unit.is_empty() { " (" (unit) ")" }
                }
                (chart::chart(graph, measure, &Options::flags(true)))
            }
        }
        h2 { "Faulty readings" }
        @if faults.is_empty() {
            p { "No faulty readings in these two hours." }
        } @else {
            div.scroll {
                table {
                    thead {
                        tr {
                            th { "Time" }
                            th { "Sensor" }
                            th { "Measure" }
                            th.num { "Value" }
                            th { "Why" }
                            @if site == Site::Review {
                                th { "Line" }
                            }
                        }
                    }
                    tbody {
                        @for (measure, sensor, fault) in &faults {
                            tr {
                                td { (clock(fault.at)) }
                                td { (sensor_name(sensor)) }
                                td { (measure_name(measure).0) }
                                td.num { (decimal(fault.value)) }
                                td { (Reason::describe(&fault.reason)) }
                                @if site == Site::Review {
                                    td { a href=(history_href(channel, fault)) { "In the History" } }
                                }
                            }
                        }
                    }
                }
            }
            @if site == Site::Review {
                p.note { "Each link opens the log line in the History." }
            }
        }
    }
}

/// The address of a faulty reading's line in the history: its day, and the
/// line's own timestamp to find it by.
fn history_href(channel: &str, fault: &graphs::Fault) -> String {
    let stamp = DateTime::from_timestamp_millis(fault.utc)
        .map(|at| at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_default();
    format!(
        "/history?day={}&channel={}&q={}",
        date_of(fault.at),
        url_encode(channel),
        url_encode(&stamp)
    )
}

/// A channel's name for a file name, such as `greenhouse`.
fn file_stem(channel: &str) -> String {
    let stem: String = channel
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if stem.is_empty() {
        "sensors".to_string()
    } else {
        stem
    }
}

/// A CSV file of a range: the points shown, hourly points, or every reading.
async fn download(
    State(app): State<App>,
    Query(query): Query<GraphQuery>,
) -> Result<Response, PageError> {
    with_db(&app, move |conn| {
        let offsets = Offsets::load(conn).map_err(internal)?;
        let Shown {
            channel, period, ..
        } = shown(conn, &query, &offsets)?
            .ok_or_else(|| PageError::not_found("There are no sensor readings yet."))?;
        let kind = filled(&query.points).unwrap_or("shown");
        let csv = match kind {
            "shown" => Graph::build(conn, &channel, &period, &offsets, None)
                .map_err(internal)?
                .map(|graph| graphs::points_csv(&graph)),
            "hours" => Graph::build(conn, &channel, &period, &offsets, Some(HOUR))
                .map_err(internal)?
                .map(|graph| graphs::points_csv(&graph)),
            "readings" if !period.range.readings_downloadable() => {
                return Err(PageError::not_found(
                    "Every reading can be downloaded for a month or less. Choose a shorter \
                     period, or the hourly points.",
                ));
            }
            "readings" => graphs::readings_csv(conn, &channel, &period, &offsets, query.faults())
                .map_err(internal)?,
            other => {
                return Err(PageError::not_found(format!(
                    "There is no download of {other}."
                )));
            }
        };
        let csv = csv.ok_or_else(|| PageError::not_found("No readings in this period."))?;
        let when = match period.range {
            Range::All => String::new(),
            _ => format!("-{}", period.first_day()),
        };
        let filename = format!(
            "{}-{}{when}-{kind}.csv",
            file_stem(&channel),
            period.range.name()
        );
        Ok((
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{filename}\""),
                ),
            ],
            csv,
        )
            .into_response())
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::discover::tests::TempDir;
    use crate::graphs::{Fault, Line, Point, midnight};
    use crate::progress::Progress;
    use crate::{analysis, db};

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn picks_a_channel_and_a_range() {
        let channels = ["#garden".to_string(), "#greenhouse".to_string()];
        assert_eq!(
            pick_channel(&channels, Some("#GreenHouse")).as_deref(),
            Some("#greenhouse")
        );
        assert_eq!(
            pick_channel(&channels, Some("#nowhere")).as_deref(),
            Some("#garden")
        );
        assert_eq!(pick_channel(&[], None), None);
        let query = GraphQuery {
            range: Some("year".into()),
            ..GraphQuery::default()
        };
        assert_eq!(query.range(), Range::Year);
        assert_eq!(GraphQuery::default().range(), Range::Hours24);
        let rolling = GraphQuery {
            range: Some("7d".into()),
            end: Some("2026-11-03T13:42:00".into()),
            around: Some("yesterday".into()),
            compare: Some("3".into()),
            ..GraphQuery::default()
        };
        assert_eq!(rolling.range(), Range::Days7);
        assert_eq!(
            rolling.end(),
            Some(midnight(date(2026, 11, 3)) + 13 * HOUR + 42 * graphs::MINUTE)
        );
        assert_eq!(rolling.around(), None);
        assert_eq!(rolling.compare(), 3);
        let many = GraphQuery {
            compare: Some("40".into()),
            ..GraphQuery::default()
        };
        assert_eq!(many.compare(), MAX_COMPARED);
        assert_eq!(GraphQuery::default().compare(), 0);
        let view = View {
            channel: "#greenhouse",
            range: Range::Day,
            at: None,
            end: None,
            faults: true,
            compare: 0,
        };
        assert_eq!(
            view.csv_href("readings"),
            "/sensors.csv?channel=%23greenhouse&range=day&points=readings"
        );
        assert_eq!(
            view.at(Some(date(2026, 11, 2))).href(),
            "/sensors?channel=%23greenhouse&range=day&at=2026-11-02"
        );
        let at = GraphQuery {
            at: Some("2025-06-11".into()),
            ..GraphQuery::default()
        };
        assert_eq!(at.at(), Some(date(2025, 6, 11)));
        let bad = GraphQuery {
            at: Some("June".into()),
            ..GraphQuery::default()
        };
        assert_eq!(bad.at(), None);
        assert_eq!(
            view.with_faults(false).with_range(Range::Year).href(),
            "/sensors?channel=%23greenhouse&range=year&faults=hide"
        );
        let hide = GraphQuery {
            faults: Some("hide".into()),
            ..GraphQuery::default()
        };
        assert!(!hide.faults());
        assert!(GraphQuery::default().faults());

        // A rolling period ends at a time, and keeps what it is compared
        // with.
        let noon = midnight(date(2026, 11, 2)) + 12 * HOUR;
        let past = view.with_range(Range::Hours24).ending(Some(noon));
        assert_eq!(
            past.with_compare(2).href(),
            "/sensors?channel=%23greenhouse&range=24h&end=2026-11-02T12:00:00&compare=2"
        );
        assert_eq!(
            past.ending(None).href(),
            "/sensors?channel=%23greenhouse&range=24h"
        );
        // Changing rows keeps the place in time: the day a rolling period
        // ends on, and the end of a calendar period's day.
        assert_eq!(
            past.with_range(Range::Week).href(),
            "/sensors?channel=%23greenhouse&range=week&at=2026-11-02"
        );
        assert_eq!(
            view.at(Some(date(2026, 11, 2)))
                .with_range(Range::Hours72)
                .href(),
            "/sensors?channel=%23greenhouse&range=72h&end=2026-11-03T00:00:00"
        );
        assert_eq!(
            past.around_href(Range::Hour, noon),
            "/sensors?channel=%23greenhouse&range=1h&around=2026-11-02T12:00:00"
        );
        // Everything has nothing before it to compare with.
        assert_eq!(
            view.with_range(Range::All).with_compare(2).href(),
            "/sensors?channel=%23greenhouse&range=all"
        );
        assert_eq!(zoom_in(Range::Days7), Some(Range::Hours72));
        assert_eq!(zoom_in(Range::Hour), None);
        assert_eq!(file_stem("#greenhouse"), "greenhouse");
        assert_eq!(file_stem("#"), "sensors");
    }

    #[test]
    fn names_periods() {
        let at = |range, day| Period::containing(range, day, 0, midnight(date(2026, 11, 5)));
        assert_eq!(
            period_name(&at(Range::Day, date(2026, 11, 5))),
            "Thursday, November 5, 2026"
        );
        assert_eq!(
            period_name(&at(Range::Week, date(2026, 11, 5))),
            "Week of November 2, 2026"
        );
        assert_eq!(
            period_name(&at(Range::Month, date(2026, 11, 5))),
            "November 2026"
        );
        assert_eq!(period_name(&at(Range::Year, date(2026, 11, 5))), "2026");
        let all = Period::containing(
            Range::All,
            date(2026, 11, 5),
            midnight(date(2025, 3, 9)),
            midnight(date(2026, 11, 5)),
        );
        assert_eq!(period_name(&all), "Everything, 2025-03-09 to 2026-11-05");

        // Rolling periods: the newest by its length, others by their end.
        let last = midnight(date(2026, 11, 5)) + 13 * HOUR;
        let shown = |period: Period| Shown {
            channel: "#greenhouse".into(),
            period,
            date: date(2026, 11, 5),
            first: 0,
            last,
            zone: "UTC-7".into(),
            compare: Compare::default(),
        };
        assert_eq!(
            shown_name(&shown(Period::newest(Range::Hours24, last))),
            "Past 24 hours"
        );
        assert_eq!(
            shown_name(&shown(Period::newest(Range::Hour, last))),
            "Past hour"
        );
        let earlier = Period::ending(Range::Hours24, midnight(date(2026, 11, 3)));
        assert_eq!(
            shown_name(&shown(earlier)),
            "24 hours ending 2026-11-03 00:00"
        );
        assert_eq!(
            shown_name(&shown(at(Range::Year, date(2026, 11, 5)))),
            "2026"
        );
    }

    #[test]
    fn finds_the_periods_to_compare_with() {
        let first = midnight(date(2026, 11, 1));
        let last = midnight(date(2026, 11, 5)) + 13 * HOUR;
        let spans = |period: &Period| -> Vec<String> {
            earlier_periods(period, first, last)
                .iter()
                .map(|earlier| {
                    format!(
                        "{} to {}",
                        time_text(earlier.start, false),
                        time_text(earlier.end, false)
                    )
                })
                .collect()
        };
        // Days back to the first reading, each ending where the next starts.
        let day = Period::ending(Range::Hours24, midnight(date(2026, 11, 5)));
        assert_eq!(
            spans(&day),
            [
                "2026-11-03 00:00 to 2026-11-04 00:00",
                "2026-11-02 00:00 to 2026-11-03 00:00",
                "2026-11-01 00:00 to 2026-11-02 00:00",
            ]
        );
        // Never more than the most a chart compares.
        assert_eq!(
            earlier_periods(&Period::newest(Range::Hour, last), first, last).len(),
            MAX_COMPARED
        );
        // Calendar periods, by their dates.
        let thursday = Period::containing(Range::Day, date(2026, 11, 5), first, last);
        assert_eq!(spans(&thursday).len(), 4);
        assert_eq!(spans(&thursday)[0], "2026-11-04 00:00 to 2026-11-05 00:00");
        let november = Period::containing(Range::Month, date(2026, 11, 5), first, last);
        assert!(spans(&november).is_empty());
        let all = Period::containing(Range::All, date(2026, 11, 5), first, last);
        assert!(spans(&all).is_empty());

        assert_eq!(earlier_words(graphs::DAY), "1 day earlier");
        assert_eq!(earlier_words(6 * graphs::DAY), "6 days earlier");
        assert_eq!(earlier_words(HOUR), "1 hour earlier");
        assert_eq!(earlier_words(3 * HOUR), "3 hours earlier");
        assert_eq!(signed(3.2), "+3.2");
        assert_eq!(signed(-1.488), "−1.488");
        assert_eq!(signed(0.0), "0");
        assert_eq!(compare_title(1), "Compare with the period before");
        assert_eq!(compare_title(3), "Compare with the 3 periods before");
    }

    #[test]
    fn warns_when_a_sensor_goes_silent() {
        assert_eq!(staleness(0), None);
        assert_eq!(staleness(graphs::MINUTE), None);
        assert_eq!(staleness(graphs::MINUTE + 1), Some("late"));
        assert_eq!(staleness(5 * graphs::MINUTE), Some("late"));
        assert_eq!(staleness(5 * graphs::MINUTE + 1), Some("stopped"));
        assert_eq!(silence(30_000), "just now");
        assert_eq!(silence(graphs::MINUTE), "just now");
        assert_eq!(silence(graphs::MINUTE + 1), "No readings for 1 minute");
        assert_eq!(silence(3 * graphs::MINUTE), "No readings for 3 minutes");
        assert_eq!(silence(2 * HOUR), "No readings for 2 hours");
        assert_eq!(silence(72 * HOUR), "No readings for 3 days");
    }

    #[test]
    fn shows_charts_tables_ranges_and_downloads() {
        let point = |at: i64, value: f64| Point {
            at,
            readings: 2,
            total: value * 2.0,
            low: value - 0.5,
            high: value + 0.5,
        };
        // 2026-11-04 00:00 and 01:00 as the logs show times.
        let (first, second) = (1_793_750_400_000, 1_793_754_000_000);
        let graph = Graph {
            start: first - 365 * graphs::DAY,
            end: second,
            point_size: 12 * HOUR,
            gap: 12 * HOUR,
            sensors: vec!["inside".into(), "outside".into()],
            measures: vec![Measure {
                measure: "temp".into(),
                lines: vec![
                    Line {
                        sensor: "inside".into(),
                        points: vec![point(first, 51.26)],
                        faults: vec![Fault {
                            at: first,
                            utc: first + 7 * HOUR,
                            value: 302.0,
                            reason: "range".into(),
                        }],
                        latest: Some((second, 51.44)),
                    },
                    Line {
                        sensor: "outside".into(),
                        points: vec![],
                        faults: vec![],
                        latest: None,
                    },
                ],
            }],
        };
        let channels = ["#greenhouse".to_string()];
        let (first_reading, last_reading) = (midnight(date(2025, 3, 9)), second);
        let shown = Shown {
            channel: "#greenhouse".into(),
            period: Period::containing(Range::Year, date(2026, 11, 4), first_reading, last_reading),
            date: date(2026, 11, 4),
            first: first_reading,
            last: last_reading,
            zone: "UTC-7".into(),
            compare: Compare::default(),
        };
        // Read three minutes after the inside sensor's newest reading.
        let newest = Newest {
            now: second + 7 * HOUR + 3 * graphs::MINUTE,
            sensors: vec![NewestSensor {
                sensor: "inside".into(),
                at: second + 7 * HOUR,
                local: "2026-11-04 01:00".into(),
                values: vec![("temp".into(), 51.44), ("humid".into(), 49.6)],
            }],
        };
        let html = page(
            Site::Review,
            &channels,
            Some((&shown, None, true)),
            Some(&graph),
            &newest,
        )
        .into_string();
        assert!(html.contains(r#"<div class="newest-name s1">inside</div>"#));
        assert!(html.contains(
            r#"<span title="Temperature"><strong>51.44</strong> °F</span><span title="Humidity"><strong>49.6</strong> % RH</span>"#
        ));
        // The review's logs are always old, so it warns of no silence.
        assert!(
            html.contains(r#"2026-11-04 01:00 · <span class="newest-age">3 minutes ago</span>"#)
        );
        assert!(html.contains(r#"<div class="newest-sensor">"#));
        assert!(!html.contains("data-now") && !html.contains("data-at"));
        assert!(html.contains(r#"<h2 class="period-name">2026</h2>"#));
        assert!(html.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=year&amp;at=2025-12-31" rel="prev">← Earlier</a>"#
        ));
        assert!(html.contains(r#"<span class="muted">Later →</span>"#));
        assert!(!html.contains(">Newest<"), "the newest period is shown");
        assert!(html.contains(r#"title="The last reading in this period">Latest</th>"#));
        assert!(html.contains("<h1>Greenhouse Sensors</h1>"));
        assert!(
            !html.contains("restoration-scale"),
            "only the live site introduces itself"
        );
        assert!(html.contains(", UTC-7</p>"));
        // The rolling ranges, then the calendar ones, and nothing to compare
        // with in this fixture.
        assert!(html.contains(r#"<span class="range-label" id="ranges-past">Past</span>"#));
        assert!(
            html.contains(r#"<a href="/sensors?channel=%23greenhouse&amp;range=24h">24 hours</a>"#)
        );
        assert!(!html.contains("ranges-compare"));
        assert!(html.contains(r#"<a href="/sensors?channel=%23greenhouse&amp;range=year" aria-current="page">Year</a>"#));
        assert!(html.contains(r#"<a href="/sensors?channel=%23greenhouse&amp;range=day">Day</a>"#));
        assert!(html.contains("<h2>Temperature (°F)</h2>"));
        assert!(
            html.contains(
                "Lines show the average reading. Shaded bands show the lowest and highest."
            )
        );
        assert!(!html.contains("Dashed lines"));
        assert!(html.contains(r#"<td class="num">51.44</td><td>2026-11-04 01:00</td>"#));
        assert!(html.contains(r#"<td class="num">50.76</td><td class="num">51.26</td><td class="num">51.76</td><td class="num">2</td>"#));
        assert!(html.contains("points=hours"));
        assert!(
            !html.contains("points=readings"),
            "a year is too long for every reading"
        );
        assert!(html.contains("Every reading can be downloaded for a month or less."));
        assert!(!html.contains("<select"), "one channel needs no menu");

        assert!(html.contains("1 faulty reading left out, marked in red."));
        assert!(html.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=year&amp;faults=hide">Hide them</a>"#
        ));
        assert!(
            html.contains(
                r#"<td class="num">51.76</td><td class="num">2</td><td class="num">1</td>"#
            )
        );
        assert!(html.contains("fault top"));

        // Zooming in to a month, and out from the breadcrumbs.
        assert!(html.contains(
            r#"data-zoom="/sensors?channel=%23greenhouse&amp;range=month&amp;at=0001-01-01""#
        ));
        assert!(html.contains(
            r#"<nav class="crumbs" aria-label="Zoom"><a href="/sensors?channel=%23greenhouse&amp;range=all&amp;at=2026-11-04">All</a>"#
        ));
        assert!(html.contains(r#"<span aria-current="page">2026</span>"#));
        assert!(html.contains(
            r#"href="/sensors/close-up?channel=%23greenhouse&amp;at=2026-11-04T00:00:00""#
        ));

        let hidden = page(
            Site::Review,
            &channels,
            Some((&shown, None, false)),
            Some(&graph),
            &Newest::default(),
        )
        .into_string();
        assert!(hidden.contains("Faulty readings are hidden."));
        assert!(hidden.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=day&amp;faults=hide">Day</a>"#
        ));
        assert!(!hidden.contains("Faulty</th>"));
        assert!(!hidden.contains("fault top"));
        assert!(hidden.contains("points=hours"));

        // A week in the past, with the newest a link away.
        let june = Shown {
            period: Period::containing(Range::Week, date(2025, 6, 11), first_reading, last_reading),
            date: date(2025, 6, 11),
            ..shown
        };
        let past = page(
            Site::Review,
            &channels,
            Some((&june, Some(date(2025, 6, 11)), true)),
            Some(&graph),
            &Newest::default(),
        )
        .into_string();
        assert!(past.contains(r#"<h2 class="period-name">Week of June 9, 2025</h2>"#));
        assert!(past.contains(
            r#"href="/sensors?channel=%23greenhouse&amp;range=week&amp;at=2025-06-16" rel="next">Later →</a>"#
        ));
        assert!(
            past.contains(r#"<a href="/sensors?channel=%23greenhouse&amp;range=week">Newest</a>"#)
        );
        assert!(past.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=month&amp;at=2025-06-11">Month</a>"#
        ));

        assert!(past.contains(r#">June 2025</a>"#));
        assert!(past.contains(r#"<span aria-current="page">Week of June 9</span>"#));
        assert!(past.contains("range=day&amp;at=0001-01-01"));

        // A day is the last step in.
        let day = Shown {
            period: Period::containing(Range::Day, date(2025, 6, 11), first_reading, last_reading),
            ..june
        };
        let one_day = page(
            Site::Review,
            &channels,
            Some((&day, Some(date(2025, 6, 11)), true)),
            Some(&graph),
            &Newest::default(),
        )
        .into_string();
        assert!(!one_day.contains("data-zoom"));
        assert!(one_day.contains(r#"<span aria-current="page">Wednesday, June 11</span>"#));

        let none = page(Site::Review, &[], None, None, &Newest::default()).into_string();
        assert!(none.contains("No readings yet."));
        assert!(none.contains("sensors analyze"));
        let live = page(Site::Live, &[], None, None, &Newest::default()).into_string();
        assert!(live.contains("within seconds") && !live.contains("Analyze"));
        assert!(live.contains("restoration-scale sensor network"));
    }

    /// A year's graph of one temperature point for the inside sensor, at a
    /// time, and the first reading and the time of the newest.
    fn year_graph(at: i64, value: f64) -> Graph {
        Graph {
            start: at - 365 * graphs::DAY,
            end: at + HOUR,
            point_size: 12 * HOUR,
            gap: 12 * HOUR,
            sensors: vec!["inside".into(), "outside".into()],
            measures: vec![Measure {
                measure: "temp".into(),
                lines: vec![Line {
                    sensor: "inside".into(),
                    points: vec![Point {
                        at,
                        readings: 2,
                        total: value * 2.0,
                        low: value - 0.5,
                        high: value + 0.5,
                    }],
                    faults: vec![],
                    latest: Some((at, value)),
                }],
            }],
        }
    }

    #[test]
    fn shows_rolling_periods_and_the_live_site() {
        // 2026-11-04 01:00 as the logs show times, 08:00 UTC.
        let last = 1_793_754_000_000;
        let graph = year_graph(last, 51.26);
        let channels = ["#greenhouse".to_string()];
        let rolling = |period: Period| Shown {
            channel: "#greenhouse".into(),
            period,
            date: date(2026, 11, 4),
            first: midnight(date(2025, 3, 9)),
            last,
            zone: "Mountain Time".into(),
            compare: Compare::default(),
        };
        // Read three minutes after the inside sensor's newest reading.
        let newest = Newest {
            now: last + 7 * HOUR + 3 * graphs::MINUTE,
            sensors: vec![NewestSensor {
                sensor: "inside".into(),
                at: last + 7 * HOUR,
                local: "2026-11-04 01:00".into(),
                values: vec![("temp".into(), 51.26)],
            }],
        };

        // The past 24 hours end with the newest reading's point, at 01:02.
        let shown = rolling(Period::newest(Range::Hours24, last));
        let html = page(
            Site::Live,
            &channels,
            Some((&shown, None, true)),
            Some(&graph),
            &newest,
        )
        .into_string();
        assert!(html.contains(r#"<h2 class="period-name">Past 24 hours</h2>"#));
        assert!(html.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=24h" aria-current="page">24 hours</a>"#
        ));
        assert!(html.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=24h&amp;end=2026-11-03T01:02:00" rel="prev">← Earlier</a>"#
        ));
        assert!(html.contains(r#"<span class="muted">Later →</span>"#));
        assert!(!html.contains(">Newest<"), "the newest period is shown");
        // Zooming in to the hour around a time, with no breadcrumbs.
        assert!(html.contains(
            r#"data-zoom="/sensors?channel=%23greenhouse&amp;range=1h&amp;around=0001-01-01T00:00:00""#
        ));
        assert!(!html.contains(r#"class="crumbs""#));
        // From the newest period, a calendar range shows its newest too.
        assert!(html.contains(r#"<a href="/sensors?channel=%23greenhouse&amp;range=day">Day</a>"#));
        assert!(html.contains(", Mountain Time</p>"));

        // The live site says what it is, warns of a silent sensor, and
        // offers no downloads.
        assert!(html.contains("<h1>Greenhouse Sensors</h1>"));
        assert!(
            html.contains("Live temperature and humidity from the Wildland Ecotech greenhouse")
        );
        assert!(html.contains("restoration-scale sensor network"));
        assert!(html.contains(&format!(r#"data-now="{}""#, newest.now)));
        assert!(html.contains(&format!(
            r#"<div class="newest-sensor late" data-at="{}">"#,
            last + 7 * HOUR
        )));
        assert!(html.contains(r#"<span class="newest-age">No readings for 3 minutes</span>"#));
        assert!(!html.contains("<h2>Download</h2>") && !html.contains("sensors.csv"));

        // Six minutes on, the sensor has stopped.
        let stopped = Newest {
            now: newest.now + 3 * graphs::MINUTE,
            ..newest
        };
        let html = page(
            Site::Live,
            &channels,
            Some((&shown, None, true)),
            Some(&graph),
            &stopped,
        )
        .into_string();
        assert!(html.contains(r#"<div class="newest-sensor stopped""#));
        assert!(html.contains("No readings for 6 minutes"));

        // An earlier day, with the newest a link away, in the review.
        let earlier = rolling(Period::ending(Range::Hours24, midnight(date(2026, 11, 2))));
        let html = page(
            Site::Review,
            &channels,
            Some((&earlier, None, true)),
            Some(&graph),
            &Newest::default(),
        )
        .into_string();
        assert!(html.contains(r#"<h2 class="period-name">24 hours ending 2026-11-02 00:00</h2>"#));
        assert!(html.contains(r#"end=2026-11-01T00:00:00" rel="prev">← Earlier</a>"#));
        assert!(html.contains(r#"end=2026-11-03T00:00:00" rel="next">Later →</a>"#));
        assert!(
            html.contains(r#"<a href="/sensors?channel=%23greenhouse&amp;range=24h">Newest</a>"#)
        );
        // Other ranges keep its end, and calendar ones its last day.
        assert!(html.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=7d&amp;end=2026-11-02T00:00:00">7 days</a>"#
        ));
        assert!(html.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=week&amp;at=2026-11-01">Week</a>"#
        ));
        assert!(html.contains("<h2>Download</h2>"));
        assert!(html.contains("range=24h&amp;end=2026-11-02T00:00:00&amp;points=readings"));

        // The hour shows every reading, and is the last step in.
        let hour = rolling(Period::newest(Range::Hour, last));
        let every = Graph {
            point_size: 1,
            gap: 2 * graphs::MINUTE,
            ..year_graph(last, 51.26)
        };
        let html = page(
            Site::Review,
            &channels,
            Some((&hour, None, true)),
            Some(&every),
            &Newest::default(),
        )
        .into_string();
        assert!(html.contains(r#"<h2 class="period-name">Past hour</h2>"#));
        assert!(html.contains("Lines show every reading."));
        assert!(!html.contains("data-zoom"));
    }

    #[test]
    fn compares_a_period_with_earlier_ones() {
        // 2026-11-04 01:00 as the logs show times.
        let last = 1_793_754_000_000;
        let graph = year_graph(last, 51.26);
        let channels = ["#greenhouse".to_string()];
        let first = midnight(date(2023, 3, 9));
        let shown = Shown {
            channel: "#greenhouse".into(),
            period: Period::containing(Range::Year, date(2026, 11, 4), first, last),
            date: date(2026, 11, 4),
            first,
            last,
            zone: "UTC-7".into(),
            compare: Compare {
                offered: 3,
                graphs: vec![Compared {
                    label: "2025".into(),
                    shift: 365 * graphs::DAY,
                    graph: year_graph(last - 365 * graphs::DAY, 48.26),
                }],
            },
        };
        let html = page(
            Site::Review,
            &channels,
            Some((&shown, None, true)),
            Some(&graph),
            &Newest::default(),
        )
        .into_string();
        // As many counts as there are earlier periods, the one shown marked.
        assert!(html.contains(r#"<span class="range-label" id="ranges-compare">Compare</span>"#));
        assert!(
            html.contains(r#"<a href="/sensors?channel=%23greenhouse&amp;range=year">Off</a>"#)
        );
        assert!(html.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=year&amp;compare=1" aria-current="page" title="Compare with the period before">1</a>"#
        ));
        assert!(html.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=year&amp;compare=3" title="Compare with the 3 periods before">3</a>"#
        ));
        assert!(!html.contains("compare=4"));
        // Other links keep the comparison.
        assert!(
            html.contains(
                r#"range=year&amp;at=2025-12-31&amp;compare=1" rel="prev">← Earlier</a>"#
            )
        );
        assert!(html.contains(
            r#"<a href="/sensors?channel=%23greenhouse&amp;range=24h&amp;compare=1">24 hours</a>"#
        ));
        // The chart and its note.
        assert!(html.contains("Dashed lines show earlier periods"));
        assert!(html.contains(r#"<span class="line-key compared ago-1"></span>2025"#));
        assert!(html.contains(r#"class="line compared ago-1 s1""#));
        // The table: the earlier year under its sensor, and how much higher
        // the average is now.
        assert!(html.contains(r#">Change</th>"#));
        assert!(html.contains(
            r#"<tr class="compared"><td><span class="line-key compared ago-1 s1"></span> 2025</td><td class="num"></td><td></td><td class="num">47.76</td><td class="num">48.26</td><td class="num">48.76</td><td class="num">+3</td><td class="num">2</td><td class="num"></td></tr>"#
        ));
        // The sensor's own row has no change.
        assert!(html.contains(
            r#"<td class="num">51.76</td><td class="num"></td><td class="num">2</td><td class="num">0</td></tr>"#
        ));
    }

    #[test]
    fn says_how_long_ago() {
        let now = 1_793_840_797_796;
        assert_eq!(ago(now, now - 59_000), "just now");
        assert_eq!(ago(now, now + 5_000), "just now");
        assert_eq!(ago(now, now - graphs::MINUTE), "1 minute ago");
        assert_eq!(ago(now, now - 59 * graphs::MINUTE), "59 minutes ago");
        assert_eq!(ago(now, now - HOUR), "1 hour ago");
        assert_eq!(ago(now, now - 47 * HOUR), "47 hours ago");
        assert_eq!(ago(now, now - 72 * HOUR), "3 days ago");
    }

    #[test]
    fn finds_each_sensors_newest_readings() {
        let root = TempDir::new("sensors-newest");
        let logs = root.0.join("logs");
        fs::create_dir_all(logs.join("wetfish")).unwrap();
        // The outside sensor's newest humidity is faulty, and the inside
        // sensor's newest reading came from a nick after a reconnect.
        fs::write(
            logs.join("wetfish/#greenhouse.log"),
            r#"--- Log opened Wed Nov 04 18:00:10 2026
18:03 < greenhouse> {"sensor":"outside","temp":"49.46","humid":"58.80","timestamp":"2026-11-05T01:03:07.195Z"}
18:03 < greenhouse> {"sensor":"inside","temp":"51.44","humid":"49.60","timestamp":"2026-11-05T01:03:07.248Z"}
18:03 < greenhouse> {"sensor":"outside","temp":"49.50","humid":"58.90","timestamp":"2026-11-05T01:03:37.195Z"}
18:04 < greenhouse> {"sensor":"outside","temp":"49.55","humid":"302","timestamp":"2026-11-05T01:04:07.195Z"}
18:04 < greenhouse_> {"sensor":"inside","temp":"51.50","humid":"49.70","timestamp":"2026-11-05T01:04:07.248Z"}
"#,
        )
        .unwrap();
        let mut conn = db::open(&root.0.join("sensors.sqlite")).unwrap();
        analysis::run(&mut conn, &[logs], None, false, &mut Progress::quiet()).unwrap();
        let offsets = Offsets::load(&conn).unwrap();

        let greenhouse = newest(&conn, "#GreenHouse", &offsets, 0).unwrap();
        // "sensor time measure value ...", for each sensor.
        let found: Vec<String> = greenhouse
            .sensors
            .iter()
            .map(|sensor| {
                let values: Vec<String> = sensor
                    .values
                    .iter()
                    .map(|(measure, value)| format!("{measure} {value}"))
                    .collect();
                format!("{} {} {}", sensor.sensor, sensor.local, values.join(" "))
            })
            .collect();
        assert_eq!(
            found,
            [
                "inside 2026-11-04 18:04 temp 51.5 humid 49.7",
                "outside 2026-11-04 18:04 temp 49.55 humid 58.9",
            ]
        );
        assert!(
            newest(&conn, "#elsewhere", &offsets, 0)
                .unwrap()
                .sensors
                .is_empty()
        );
    }

    #[test]
    fn shows_a_close_up_with_its_faults_and_their_lines() {
        // 2026-11-04 00:00 as the logs show times, 07:00 UTC.
        let at = 1_793_750_400_000;
        let close_up_graph = Graph {
            start: at - CLOSE_UP_SIDE,
            end: at + CLOSE_UP_SIDE,
            point_size: 1,
            gap: 2 * graphs::MINUTE,
            sensors: vec!["inside".into()],
            measures: vec![Measure {
                measure: "humid".into(),
                lines: vec![Line {
                    sensor: "inside".into(),
                    points: vec![Point {
                        at: at - 30_000,
                        readings: 1,
                        total: 40.0,
                        low: 40.0,
                        high: 40.0,
                    }],
                    faults: vec![Fault {
                        at,
                        utc: at + 7 * HOUR,
                        value: 75.5,
                        reason: "spike".into(),
                    }],
                    latest: None,
                }],
            }],
        };
        let shown = Shown {
            channel: "#greenhouse".into(),
            period: Period::containing(Range::Day, date(2026, 11, 4), 0, at + HOUR),
            date: date(2026, 11, 4),
            first: 0,
            last: at + HOUR,
            zone: "UTC-7".into(),
            compare: Compare::default(),
        };
        let html = close_up(Site::Review, &shown, at, &close_up_graph).into_string();
        assert!(html.contains(
            r#"<h2 class="period-name">Close-up of 00:00:00 on Wednesday, November 4, 2026</h2>"#
        ));
        assert!(html.contains(r#">Wednesday, November 4</a>"#));
        assert!(html.contains(r#"<span aria-current="page">Close-up</span>"#));
        assert!(html.contains("<h1>Greenhouse Sensors</h1>"));
        assert!(html.contains("Every reading from 23:00:00 to 01:00:00, UTC-7</p>"));
        assert!(html.contains("Faulty readings are left out of the lines and shown in red."));
        assert!(html.contains(
            r#"href="/sensors/close-up?channel=%23greenhouse&amp;at=2026-11-03T23:00:00" rel="prev""#
        ));
        assert!(html.contains("<h2>Humidity (% RH)</h2>"));
        assert!(html.contains("fault-dot"));
        assert!(html.contains(
            r#"<td>00:00:00</td><td>inside</td><td>Humidity</td><td class="num">75.5</td><td>spike</td>"#
        ));
        assert!(html.contains(
            r#"href="/history?day=2026-11-04&amp;channel=%23greenhouse&amp;q=2026-11-04T07%3A00%3A00.000Z""#
        ));
        // The live site has no history to link to.
        let live = close_up(Site::Live, &shown, at, &close_up_graph).into_string();
        assert!(live.contains("<td>spike</td></tr>"));
        assert!(!live.contains("/history") && !live.contains("<th>Line</th>"));

        let quiet = Graph {
            measures: vec![],
            ..close_up_graph
        };
        assert!(
            close_up(Site::Review, &shown, at, &quiet)
                .into_string()
                .contains("No faulty readings in these two hours.")
        );

        let query = CloseUpQuery {
            channel: None,
            at: Some("2026-11-04T00:00:00".into()),
        };
        assert_eq!(query.at(), Some(at));
        assert_eq!(CloseUpQuery::default().at(), None);
        assert_eq!(
            close_up_href("#greenhouse", at + 1_234),
            "/sensors/close-up?channel=%23greenhouse&at=2026-11-04T00:00:01"
        );
    }
}

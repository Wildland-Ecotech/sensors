# Reviewing in a browser

```bash
sensors review
sensors review --port 8080 --db /path/to/other.sqlite
```

`sensors review` serves the review pages at <http://127.0.0.1:7172/> until
you press Ctrl+C. The port differs from `wot review`'s 7171, so both can run
at once. It only listens on 127.0.0.1, so only this computer can open it,
and it has no login. Pages are plain HTML and work without JavaScript. The
only script adds hover tooltips to the charts. Pages look like the main
website, see [Look](#look).

## Pages

- **Overview:** how many log files and lines were imported and when, and
  each sensor's measures with their latest reading, when it was taken, how
  many readings there are, and since when. Times are as the logs show them,
  see [Time zones](readings.md#time-zones). **Analyze now** reads new lines.
- **Sensors:** at the top, each sensor's newest readings that are not
  faulty, when they were taken and how long ago. Then a chart of each
  measure, such as temperature and humidity, with a line for each sensor,
  see [Graphs](#graphs). Links above the charts choose the period, see
  [Periods](#periods): the **Past** row for rolling periods, opening on the
  past 24 hours, and the **Calendar** row for a day, week, month or year, or
  everything. **Earlier** and **Later** step one period at a time, as far as
  the readings go, and **Newest** comes back. The **Compare** row draws
  earlier periods over the charts, see [Comparing](#comparing). Click a
  chart to zoom in, see [Zooming](#zooming). Under each chart, each sensor's
  latest reading in the period, and its lowest, average and highest. Below
  them, CSV downloads of the period.
- **Close-up:** the two hours around a time, every reading on its own,
  opened from a fault mark. Its faulty readings are listed with a
  link to each one's line in the History, and **An hour earlier** and **An
  hour later** move along.
- **History:** the lines said in channels one day at a time, the way irssi
  shows them, newest first, 200 to a page. It opens on the most recent day,
  with filters for a channel, a day and text the lines contain. Below them,
  every day with lines, by month, links to that day. Private messages are
  left out.
- **Analyze:** the channels to process, the log folders the imported files
  came from, and **Analyze now**, which does what `sensors analyze` does
  with them. The channels are changed with `sensors analyze --channel`, see
  [Channels](logs.md#channels). Tick
  **Read the readings from every line again** to do what `--rebuild` does.
  It runs in the background, and the page reloads itself with a progress bar
  for each step until it is done. Other pages keep working meanwhile,
  showing the data from before it, with a banner. New network folders inside
  the log folders are found too, but a log folder never imported needs
  `sensors analyze FOLDER` once.

## Graphs

- **One device.** Every nick that posted to a channel counts as the same
  device, since one that reconnects often comes back as `greenhouse1` or
  `greenhouse10`. So a line is one measure from one sensor, every nick
  together.
- **Points.** A period is cut into points of one size, the smallest that
  keeps a line under 800 points: 2 minutes for a day or 24 hours, 15 for 72
  hours, a week or 7 days, an hour for a month or 30 days, 12 hours for a
  year or 365 days, and a day or a week for everything. The line goes
  through each point's mean, and a faint band spans its lowest to highest
  reading. The past hour shows every reading on its own, as a close-up
  does, and its lines break where readings are more than two minutes apart.
- **Gaps.** Where a point has no readings, such as when the device was
  offline, the line breaks, so a gap shows as a gap.
- **Times.** Points and ticks fall on the logs' hours and midnights, see
  [Time zones](readings.md#time-zones).
- **Copies.** Points under an hour average the readings themselves, and a
  reading posted under two nicks at the same moment counts once. Longer
  points add up the hourly totals, which count it twice; such copies are
  rare.
- **Units.** `temp` is shown as °F, since the greenhouse's temperatures step
  by 0.18, a tenth of a degree Celsius, and `humid` as % RH. Other measures
  show their field's name.
- **Colors.** Each sensor keeps its color across measures and ranges, in
  the order of their names, checked for color blindness and for contrast on
  the page's dark background.
- **Warning lines.** A temperature chart with readings below 32 °F, or
  above 100 °F, has a dashed line across it at that level: blue for
  freezing, yellow for heat. The lowest and highest readings of each point
  count, and so do the earlier periods a chart is compared with. The axis
  reaches the level, so the line shows even when every reading is past it.
  The level at the line's left end explains the line when pointed at, or
  focused with Tab. The levels are in `warnings()` in `src/faults.rs`,
  beside the rules for faulty readings; readings past them are real and
  left in.
- **Faulty readings.** [Faulty readings](readings.md#faulty-readings) are
  left out of the lines, the axis and the tables, and flagged as red
  triangles along the top or bottom edge, on the side their values lie
  beyond, one for each sensor and point. The mark's title, and the tooltip,
  say how many there were, their values and why they are faulty. Hovering a
  mark, or focusing it with Tab, draws its readings into the chart as a
  dashed red line through their values, from the line's point before them to
  the one after, to see what they would look like included; when they lie
  off the chart, its scale stretches to hold them until you move away.
  Clicking a mark opens a close-up of it, see [Zooming](#zooming). Above the
  charts, the number left out in the period, and **Hide them** to leave the
  marks out, which stays set as you change periods; **Show them** brings
  them back. The table under each chart counts them for each sensor.
- **Tooltips.** Hovering over a chart, or focusing it with Tab and using the
  arrow keys, Home and End, shows the time of the nearest point and every
  sensor's mean, lowest and highest there, and any faulty readings left out
  of it. Without the script, the table under each chart, the marks' titles
  and the downloads give the same values.

### Periods

- **Rolling periods**, the **Past** row: the hour, 24 or 72 hours, or 7, 30
  or 365 days, ending with the newest reading, so a chart never ends in time
  without readings. The page opens on the past 24 hours. **Earlier** and
  **Later** step by the period's length. The address names them
  `range=1h`, `24h`, `72h`, `7d`, `30d` or `365d`, with `end` for a period
  ending earlier, such as `end=2026-11-03T13:42:00`.
- **Calendar periods**, the **Calendar** row, for a specific day or month
  in the past: a day runs midnight to midnight, a week Monday to Sunday,
  and months and years are calendar ones. Everything runs from the first
  reading to the newest. The address's `at` is a date in the period shown,
  such as `at=2025-06-11`; changing the range keeps it, so a week in June
  becomes June, then 2025.
- **Between the rows**, the place in time is kept: a calendar range opens
  on the day a rolling period ends on, and a rolling range ends with a
  calendar period's day.
- **Times** are as the logs show them, with the time zone after the
  period's times: the logs' offset, such as `UTC-7`, or on the live site,
  the name of its `--time-zone`, such as Mountain Time.
- **Links** to a period can be shared or bookmarked. A rolling period
  without `end` always shows the newest readings.

### Comparing

The **Compare** row draws up to 7 earlier periods over the charts: the
periods just before the one shown, each as long as it. Only counts with
readings are offered, and everything has nothing to compare with. The
address's `compare` is the count, which other links keep.

- **Lines.** Each earlier period is a dashed line of its sensor's color,
  fainter the earlier it is, moved along to start where the period shown
  does. Earlier periods show their means, without bands.
- **Names.** Rolling periods are named for how much earlier they are, such
  as `1 day earlier`, and calendar periods by their own names, such as
  `October 2026`.
- **Calendar periods** start together: a longer month before a shorter one
  is cut to its length.
- **Tooltips** show each earlier period's value and how much higher or
  lower the sensor is now. The past hour compares each reading with the
  earlier one within a minute of it.
- **Tables** list each earlier period under its sensor, with its lowest,
  average and highest, and **Change**: the average now, less its own.

### Zooming

- **Clicking a chart** opens the period one step in. A rolling period zooms
  to the next shorter one around the time clicked: 365 days to 30 days, 7
  days, 72 hours, 24 hours and the hour, the last step. A calendar period
  zooms to the one that holds the time clicked: everything to a year, a
  year to a month, a month to a week and a week to a day, the last step.
  With a chart focused, Enter zooms in at the point the tooltip shows.
- **The times below a chart** link to the same periods, so zooming works
  without the script too.
- **The breadcrumbs** above a calendar period's name, such as `All › 2025 ›
  June 2025 › Week of June 9`, zoom back out.
- **A fault mark** opens a close-up of the two hours around its first
  faulty reading. There, spikes are red dots at their values, so a humidity
  spike from watering, which rises and falls over several readings, can be
  told from a glitch of one reading. Readings out of range stay as marks
  along the edge, since their values would flatten the chart. A line
  breaks where readings are more than two minutes apart.
- **In the History** opens the faulty reading's day in the History, filtered
  to its line by the timestamp in it; clear the filter to read the lines
  around it.

### Downloads

CSV files of the period shown, with a header row, oldest first, every nick
together, named for the channel, range, first day and kind, such as
`greenhouse-week-2026-11-02-readings.csv`. Only the review has them; the
live site, open to anyone, does not. Earlier periods compared with are not
in them.

- **The points shown** and **hourly points:** `time` (the point's start,
  as the logs show it), `sensor`, `measure`, `readings`, `mean`, `low`,
  `high`, leaving faulty readings out.
- **Every reading**, for a month, 30 days or less: `time` (as the logs show
  it), `utc`, `sensor`, `measure`, `value`, `fault`. While faulty readings
  are flagged, they are included with `range` or `spike` in `fault`, which
  is empty for the rest; while they are hidden, they are left out. Longer
  ranges would be hundreds of megabytes, so they offer the hourly points
  instead.

## Look

Pages follow the main website, [wildland.eco](https://wildland.eco), from
its style guide: its dark background, green accent and gradient headings,
and its fonts, Red Hat Display, Clash Display and Satoshi, which are built
in from `src/review/fonts/` and served under `/fonts/`. There is no light
mode, as there. The wordmark in the header links to the main website.

## Code

The pages live in `src/review/`, built on the server with
[maud](https://maud.lambda.xyz/) and served with
[axum](https://github.com/tokio-rs/axum). Charts are drawn in
`src/review/chart.rs` from the points `src/graphs.rs` reads, and
`src/review/chart.js` adds their tooltips. Each request reads the database on
its own connection; the write-ahead log lets pages read while an analysis
writes. The server and the Analyze page come from wot's `wot review`.

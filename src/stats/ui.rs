use super::*;
use crate::i18n::t as translate;
use crate::{
    AppCore,
    quota::QuotaReport,
};
use chrono::NaiveDate;
use eframe::egui::{self, Color32, Ui};
use pricing::Pricing;
use crate::numbers::{compact, decimal, integer};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex, mpsc},
};
mod visuals;
mod budgets;

fn dimensions() -> [&'static str; 4] {
    [
        translate("stats.tool"),
        translate("stats.profile"),
        translate("stats.model"),
        translate("stats.project"),
    ]
}
const COST: usize = 9;
const TOKENS: usize = 10;
fn metrics() -> [&'static str; 11] {
    [
        translate("stats.sessions"),
        translate("stats.turns"),
        translate("stats.calls"),
        translate("stats.input"),
        translate("stats.output"),
        translate("stats.cache_read"),
        translate("stats.cache_write"),
        translate("stats.reason"),
        translate("stats.duration"),
        translate("stats.api"),
        translate("stats.tokens"),
    ]
}

impl Dashboard {
    pub fn price_editor(&mut self, ui: &mut Ui, rates: &mut Vec<Rate>, automatic: &mut bool) {
        self.pricing.controls(ui, automatic, rates);
        ui.small(translate("stats.estimate"));
        ui.label(crate::ui_theme::semibold(translate("stats.prices_overrides")));
        ui.small(translate("stats.prices"));
        ui.small(translate("stats.prices_help"));
        let mut remove = None;
        egui::ScrollArea::horizontal().show(ui, |ui| {
            egui::Grid::new("prices").striped(true).show(ui, |ui| {
                for label in [
                    translate("stats.prefix"),
                    translate("stats.input"),
                    translate("stats.output"),
                    translate("stats.read"),
                    translate("stats.write"),
                ] {
                    ui.label(crate::ui_theme::semibold(label));
                }
                ui.end_row();
                for (i, r) in rates.iter_mut().enumerate().filter(|(_, r)| r.is_manual()) {
                    if r.catalog_missing.is_some() {
                        ui.label(&r.prefix);
                    } else {
                        r.manual |= ui.add(crate::ui_theme::input(ui, &mut r.prefix).desired_width(165.)).changed();
                    }
                    for (column, p) in r.usd.iter_mut().enumerate() {
                        if let Some(missing) = &mut r.catalog_missing
                            && missing[column] {
                                if crate::ui_theme::button(ui, "— +").clicked() { missing[column] = false; }
                                continue;
                            }
                        r.manual |= ui.add(egui::DragValue::new(p).speed(0.01).range(0.0..=1e9).max_decimals(6)).changed();
                    }
                    if ui.add(crate::ui_theme::danger_button(ui,translate("stats.remove"))).clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
        });
        if let Some(i) = remove {
            rates.remove(i);
        }
        if crate::ui_theme::button(ui, translate("stats.add")).clicked() {
            rates.push(Rate { prefix: String::new(), usd: [0.; 4], manual: true, catalog_missing: None });
        }
    }
}

#[derive(Default)]
struct Data {
    skipped: usize,
    paths: HashMap<u64, PathBuf>,
    rows_by_session: HashMap<u64, std::ops::Range<usize>>,
    ids: HashMap<String, Uuid>,
    today: u64,
    week: [u64; 7],
    usage: HashMap<Uuid, [u64; 3]>,
    mixed: HashSet<u64>,
    rows: Vec<Row>,
    choices: [BTreeSet<String>; 4],
    quota: HashMap<Uuid, Vec<(i64, Counts)>>,
    marks: Vec<(DateTime<Local>, String, String)>,
}

struct Row {
    time: DateTime<Local>,
    session: u64,
    key: [String; 4],
    n: Counts,
}

fn dataset(
    index: Index,
    mut switches: Vec<SwitchHistoryEntry>,
    names: HashMap<Uuid, String>,
    isolated: HashMap<PathBuf, Uuid>,
) -> Data {
    let mut d = Data::default();
    switches.sort_by_key(|s| s.from);
    let name = |s: &SwitchHistoryEntry| {
        format!(
            "{} · {}",
            names
                .get(&s.profile_id)
                .or(s.profile_name.as_ref())
                .map(String::as_str)
                .unwrap_or(translate("stats.unknown")),
            &s.profile_id.to_string()[..8]
        )
    };
    let mut histories: HashMap<ProviderId, Vec<_>> = HashMap::new();
    for s in &switches {
        histories.entry(s.provider).or_default().push(s);
        d.marks.push((s.from.with_timezone(&Local), s.provider.display_name().into(), name(s)));
    }
    let workspace: BTreeMap<_, _> = index.values().flat_map(|e| e.workspaces.clone()).collect();
    let today = Local::now().date_naive();
    let cutoff = Utc::now().timestamp() - 604800;
    for (path, e) in index {
        let Some(tool) = e.tool else { continue };
        // Isolated homes have their own launch attribution, independent of global switches.
        let launch = isolated.get(&path).map(|&profile_id| SwitchHistoryEntry {
            provider: tool,
            profile_id,
            profile_name: None,
            from: DateTime::<Utc>::MIN_UTC,
        });
        let launch_history;
        let history = if let Some(ref s) = launch {
            launch_history = [s];
            &launch_history[..]
        } else {
            histories.get(&tool).map(Vec::as_slice).unwrap_or_default()
        };
        let id = if tool == ProviderId::Agy {
            path.ancestors().nth(3).and_then(Path::file_name)
        } else {
            path.file_stem()
        }
        .and_then(|s| s.to_str())
        .unwrap_or("");
        let session = session_key(&path);
        let row_start = d.rows.len();
        let mut attribution = None;
        for b in e.rows() {
            let project =
                if b.project.is_empty() { workspace.get(id).unwrap_or(&e.project) } else { &b.project };
            let mut groups = BTreeMap::new();
            // Old hours normally need only their aggregate. Keep exact points
            // for quota, switch boundaries and non-integral local UTC offsets.
            let Some(&(first, _)) = b.points.first() else { continue };
            let start = first.div_euclid(3600) * 3600;
            let end = start + 3600;
            let aggregate = [(first, b.total)];
            let local_hour =
                |t| DateTime::<Utc>::from_timestamp(t, 0).map(|dt| dt.with_timezone(&Local).hour());
            let points = if end < cutoff
                && local_hour(start) == local_hour(end - 1)
                && history.partition_point(|s| s.from.timestamp() <= start)
                    == history.partition_point(|s| s.from.timestamp() < end)
            {
                &aggregate[..]
            } else {
                &b.points[..]
            };
            for &(t, n) in points {
                let Some(time) = DateTime::<Utc>::from_timestamp(t, 0).map(|x| x.with_timezone(&Local))
                else {
                    continue;
                };
                let i = history.partition_point(|s| s.from.timestamp() <= t);
                if i > 0 && t >= cutoff {
                    d.quota.entry(history[i - 1].profile_id).or_default().push((t, n));
                }
                groups
                    .entry((time.date_naive(), time.hour(), i))
                    .or_insert((time, Counts::default()))
                    .1
                    .add(n);
            }
            for ((_, _, i), (time, n)) in groups {
                let mut key = [
                    tool.display_name().into(),
                    if i == 0 { translate("stats.unknown").into() } else { name(history[i - 1]) },
                    b.model.clone(),
                    project.clone(),
                ];
                for (val, set) in key.iter_mut().zip(&mut d.choices) {
                    if val.is_empty() {
                        *val = translate("stats.unknown").into();
                    }
                    set.insert(val.clone());
                }
                let profile = i.checked_sub(1).map(|j| history[j].profile_id);
                if attribution.replace(profile).is_some_and(|old| old != profile) {
                    d.mixed.insert(session);
                }
                let age = (today - time.date_naive()).num_days();
                if (0..7).contains(&age){d.week[6-age as usize]+=n.tokens();}
                if age == 0 {
                    d.today += n.tokens();
                }
                if let Some(id) = profile {
                    d.ids.insert(key[1].clone(), id);
                    let totals = d.usage.entry(id).or_default();
                    for (v, days) in totals.iter_mut().zip([1, 7, 30]) {
                        if (0..days).contains(&age) {
                            *v += n.tokens();
                        }
                    }
                }
                d.rows.push(Row { session, time, key, n });
            }
        }
        d.rows_by_session.insert(session, row_start..d.rows.len());
        d.paths.insert(session, path);
    }
    d
}

fn session_key(path: &Path) -> u64 {
    // Hash Path components, not the raw string: Windows accepts both slash styles.
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    h.finish()
}

// Short-lived values; boxing the large variant buys nothing.
#[allow(clippy::large_enum_variant)]
enum Event {
    Progress(usize, usize),
    Done(anyhow::Result<Data>),
}
#[derive(Default, PartialEq, Clone)]
struct Filter {
    by: usize,
    span: usize,
    dates: [String; 2],
    selected: [String; 4],
    profile: Option<Uuid>,
    session: Option<u64>,
}

impl Filter {
    fn fit_session(&mut self, rows: &[Row]) {
        let mut dates = rows.iter().map(|r| r.time.date_naive());
        if let Some(first) = dates.next() {
            let (a, b) = dates.fold((first, first), |(a, b), v| (a.min(v), b.max(v)));
            self.dates = [a.to_string(), b.to_string()];
            self.span = 5;
            self.by = usize::from(a != b);
        }
    }
    fn range(&self, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
        let start = match self.span {
            0 => today,
            1 => today - Duration::days(6),
            2 => today - Duration::days(29),
            3 => today - Duration::days(89),
            4 => today.with_ordinal(1)?,
            6 => today.with_day(1)?,
            _ => {
                let a = self.dates[0].parse().ok()?;
                let b = self.dates[1].parse().ok()?;
                return (a <= b).then_some((a, b));
            }
        };
        Some((start, today))
    }
}

#[derive(Default)]
struct Sum {
    sessions: HashSet<u64>,
    n: Counts,
    cost: f64,
    unknown: bool,
    priced: u64,
}

impl Sum {
    fn remote(&self) -> Value {
        serde_json::json!({"sessions":self.sessions.len(),"metrics":self.n,"tokens":self.n.tokens(),
            "usd":self.value(COST),"priced_tokens":self.priced})
    }
    fn add(&mut self, r: &Row, cost: Option<f64>) {
        self.sessions.insert(r.session);
        self.n.add(r.n);
        if let Some(x) = cost {
            self.cost += x;
            self.priced += r.n.tokens();
        } else if r.n.tokens() > 0 || r.key[0] == ProviderId::Agy.display_name() {
            self.unknown = true;
        }
    }
    fn values(&self) -> [f64; 11] {
        std::array::from_fn(|i| if i == COST { self.cost } else { self.count(i) as f64 })
    }
    fn value(&self, i: usize) -> Option<f64> {
        if self.sessions.is_empty() || (i == COST && (self.unknown || self.n.tokens() == 0)) {
            None
        } else {
            Some(self.values()[i])
        }
    }
    fn count(&self, i: usize) -> u64 {
        let n = self.n;
        [self.sessions.len() as u64, n.turns, n.tools, n.input, n.output, n.read,
            n.write, n.reason, n.seconds, 0, n.tokens()][i]
    }
    fn short(&self, i: usize) -> String {
        if self.value(i).is_none() {
            return "—".into();
        }
        match i {
            COST => format!("${}", decimal(self.cost, 3)),
            8 => format!(
                "{}:{:02}:{:02}",
                integer(self.n.seconds / 3600),
                self.n.seconds / 60 % 60,
                self.n.seconds % 60
            ),
            _ => compact(self.count(i)),
        }
    }
    fn label(&self, i: usize) -> String {
        if i == COST {
            if self.unknown || self.n.tokens() == 0 {
                translate("stats.unknown").into()
            } else {
                format!("{} USD", decimal(self.cost, 4))
            }
        } else if i == 8 {
            format!(
                "{:0>2}:{:02}:{:02}",
                integer(self.n.seconds / 3600),
                self.n.seconds / 60 % 60,
                self.n.seconds % 60
            )
        } else {
            integer(self.count(i))
        }
    }
}

#[derive(Default)]
struct Report {
    cache_difference: Option<f64>,
    total: Sum,
    series: BTreeMap<String, Sum>,
    details: [BTreeMap<String, Sum>; 4],
    export: BTreeMap<(String, [String; 4]), Sum>,
    prior: Sum,
    prior_series: BTreeMap<String, Sum>,
    days: BTreeMap<NaiveDate, Sum>,
    heat: BTreeMap<(usize, usize), Sum>,
    sessions: BTreeMap<u64, Sum>,
    mixed: HashSet<u64>,
    previous_projects: HashMap<String, u64>,
    last: HashMap<String, DateTime<Local>>,
    active_hours: [u64; 24],
    marks: Vec<(String, String)>,
}

impl Report {
    fn cache_savings(&self) -> Option<f64> {
        self.cache_difference.filter(|_| self.total.value(COST).is_some())
    }
    fn remote_rows(map: &BTreeMap<String, Sum>) -> Vec<Value> {
        map.iter().map(|(name, sum)| serde_json::json!({
            "name":crate::logs::mask_secrets(name), "summary":sum.remote()
        })).collect()
    }

    fn remote_details(&self, privacy: bool) -> Vec<Value> {
        self.details.iter().enumerate().map(|(i, map)| {
            if privacy && i != 0 { Value::Null } else { serde_json::json!(Self::remote_rows(map)) }
        }).collect()
    }

    fn build(
        data: &Data,
        f: &Filter,
        price: impl Fn(&str, Counts) -> Option<f64>,
        range: (NaiveDate, NaiveDate),
    ) -> Self {
        let mut out = Self { cache_difference: Some(0.), ..Default::default() };
        let within = |t: DateTime<Local>| (range.0..=range.1).contains(&t.date_naive());
        let span = range.1 - range.0 + Duration::days(1);
        for r in &data.rows {
            if f.session.is_some_and(|id| id != r.session)
                || f.profile.is_some_and(|id| data.ids.get(&r.key[1]) != Some(&id))
                || f.selected.iter().zip(&r.key).any(|(a, b)| !a.is_empty() && a != b)
            {
                continue;
            }
            if !within(r.time) {
                // Shift local wall time, not UTC: a comparison day can be 23 or 25 hours.
                if let Some(aligned) = r.time.naive_local().checked_add_signed(span)
                    && (range.0..=range.1).contains(&aligned.date())
                {
                    let cost = price(&r.key[2], r.n);
                    out.prior.add(r, cost);
                    *out.previous_projects.entry(r.key[3].clone()).or_default() += r.n.tokens();
                    out.prior_series.entry(local_period(aligned, f.by)).or_default().add(r, cost);
                }
                continue;
            }
            let cost = price(&r.key[2], r.n);
            if r.n.read > 0 || r.n.write > 0 {
                let uncached = Counts { input: r.n.input + r.n.read + r.n.write, read: 0, write: 0, ..r.n };
                out.cache_difference = out.cache_difference.zip(price(&r.key[2], uncached)).zip(cost)
                    .map(|((net, full), actual)| net + (full - actual));
            }
            out.sessions.entry(r.session).or_default().add(r, cost);
            if data.mixed.contains(&r.session) {
                out.mixed.insert(r.session);
            }
            out.days.entry(r.time.date_naive()).or_default().add(r, cost);
            out.last.entry(r.key[1].clone()).and_modify(|t| *t = (*t).max(r.time)).or_insert(r.time);
            out.active_hours[r.time.hour() as usize] += r.n.seconds;
            out.total.add(r, cost);
            let p = period(r.time, f.by);
            out.series.entry(p.clone()).or_default().add(r, cost);
            out.export.entry((p, r.key.clone())).or_default().add(r, cost);
            for (map, k) in out.details.iter_mut().zip(&r.key) {
                map.entry(k.clone()).or_default().add(r, cost);
            }
            out.heat
                .entry((r.time.weekday().num_days_from_monday() as usize, r.time.hour() as usize))
                .or_default()
                .add(r, cost);
        }
        for (t, tool, account) in &data.marks {
            if within(*t)
                && f.profile.is_none_or(|id| data.ids.get(account) == Some(&id))
                && (f.selected[0].is_empty() || &f.selected[0] == tool)
                && (f.selected[1].is_empty() || &f.selected[1] == account)
            {
                out.marks.push((
                    period(*t, f.by),
                    format!("{} · {tool} → {account}", t.format("%d/%m/%Y %H:%M")),
                ));
            }
        }
        out
    }
    fn bytes(&self, json: bool) -> anyhow::Result<Vec<u8>> {
        let mut csv = String::from(
            "\u{feff}period,tool,profile,model,project,sessions,turns,tools,input,output,cache_read,cache_write,reasoning,seconds,usd,tokens,attribution\r\n",
        );
        let mut rows = Vec::new();
        for ((p, k), s) in &self.export {
            let cost = (!s.unknown && s.n.tokens() > 0).then_some(s.cost);
            let confidence = if !self.mixed.is_disjoint(&s.sessions) {
                "mixed"
            } else if crate::i18n::matches("stats.unknown", &k[1]) {
                "unknown"
            } else {
                "estimated"
            };
            if json {
                rows.push(serde_json::json!({"period":p,"tool":k[0],"profile":k[1],"model":k[2],"project":k[3],"sessions":s.sessions.len(),"metrics":s.n,"usd":cost,"tokens":s.n.tokens(),"attribution":confidence}));
            } else {
                csv += &quote(p);
                for v in k {
                    csv += &format!(",{}", quote(v));
                }
                for v in &s.values()[..9] {
                    csv += &format!(",{v:.0}");
                }
                csv += &format!(
                    ",{},{},{confidence}\r\n",
                    cost.map(|x| format!("{x:.8}")).unwrap_or_default(),
                    s.n.tokens()
                );
            }
        }
        Ok(if json { serde_json::to_vec_pretty(&rows)? } else { csv.into_bytes() })
    }
}

pub struct Dashboard {
    budgets: budgets::Budgets,
    pub budget_alert: bool,
    pub prices_open: bool,
    export: Option<&'static str>,
    pricing: Pricing,
    paths: SessionScanPaths,
    root: PathBuf,
    ctx: egui::Context,
    rx: Option<mpsc::Receiver<Event>>,
    status: String,
    refresh_language: bool,
    data: Data,
    filter: Filter,
    cached: Option<(Filter, NaiveDate, Vec<Rate>)>,
    remote_cached: Option<(Filter, NaiveDate, Vec<Rate>, bool, Value)>,
    report: Report,
    metric: usize,
    pub privacy: bool,
    pub open_sessions: Option<HashSet<PathBuf>>,
    pub open_account: Option<Uuid>,
    indexed: Option<NaiveDate>,
    last_attempt: Option<std::time::Instant>,
    back: Vec<(Filter, usize)>,
    page: usize,
    desc: bool,
}

impl Dashboard {
    pub fn new(paths: SessionScanPaths, root: PathBuf, ctx: egui::Context) -> Self {
        Self {
            budgets: budgets::Budgets::load(&root),
            budget_alert: false,
            prices_open:false,
            export:None,
            pricing: Pricing::new(&root),
            paths,
            root,
            ctx,
            rx: None,
            status: String::new(),
            refresh_language: false,
            data: Data::default(),
            filter: default_filter(),
            cached: None,
            remote_cached: None,
            report: Report::default(),
            metric: TOKENS,
            privacy: false,
            open_sessions: None,
            open_account: None,
            indexed: None,
            last_attempt: None,
            back: Vec::new(),
            page: 0,
            desc: true,
        }
    }
    fn start(&mut self, core: &Arc<Mutex<AppCore>>) {
        let (switches, names) = {
            let c = core.lock().unwrap();
            (
                c.vault.switch_history().to_vec(),
                c.vault.profiles().iter().map(|p| (p.id, p.name.clone())).collect(),
            )
        };
        let paths = self.paths.clone();
        let cache = self.root.join("stats_index.json");
        let ctx = self.ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.status = translate("stats.search").into();
        std::thread::spawn(move || {
            let (files, isolated) = discover(&paths);
            let count = files.len();
            let result = index(&cache, files, |i, m| {
                let _ = tx.send(Event::Progress(i, m));
                ctx.request_repaint();
            })
            .map(|idx| {
                let skipped = count - idx.len();
                Data { skipped, ..dataset(idx, switches, names, isolated) }
            });
            let _ = tx.send(Event::Done(result));
            ctx.request_repaint();
        });
    }
    pub fn language_changed(&mut self) {
        // Refresh translated dimension values once any in-flight index write finishes.
        self.refresh_language = true;
        for selected in &mut self.filter.selected {
            if crate::i18n::matches("stats.unknown", selected) {
                *selected = translate("stats.unknown").into();
            }
        }
    }
    pub fn poll(&mut self, core: &Arc<Mutex<AppCore>>) {
        let automatic_prices = core.lock().unwrap().settings.auto_refresh_prices;
        if self.pricing.poll(automatic_prices, &self.ctx) {
            self.budgets.dirty = true;
            self.cached = None;
            self.remote_cached = None;
        }
        let due = self.last_attempt.is_none_or(|t| {
            t.elapsed().as_secs() >= 180
                || (t.elapsed().as_secs() >= 5
                    && self.indexed.is_some_and(|d| d != Local::now().date_naive()))
        });
        if self.rx.is_none() && (due || self.refresh_language) {
            self.refresh_language = false;
            self.start(core);
        }
        while let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(Event::Progress(i, m)) => self.status = tr!("stats.index", current = integer(i), total = integer(m)),
                Ok(Event::Done(result)) => {
                    self.rx = None;
                    self.last_attempt = Some(std::time::Instant::now());
                    match result {
                        Ok(data) => {
                            if let Some(id) = self.filter.session
                                && !self.data.rows_by_session.contains_key(&id)
                                && let Some(rows) = data.rows_by_session.get(&id)
                            {
                                self.filter.fit_session(&data.rows[rows.clone()]);
                            }
                            self.indexed = Some(Local::now().date_naive());
                            self.data = data;
                            self.budgets.dirty = true;
                            self.cached = None;
                            self.remote_cached = None;
                            self.status = tr!(
                                "stats.updated",
                                time = Local::now().format("%H:%M:%S"),
                                count = integer(self.data.skipped)
                            );
                        }
                        Err(e) => self.status = tr!("stats.index_error", error = e),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => {
                    self.rx = None;
                    self.last_attempt = Some(std::time::Instant::now());
                    self.status = translate("stats.interrupted").into();
                }
            }
        }
        if self.indexed == Some(Local::now().date_naive()) {
            let core = core.lock().unwrap();
            if self.budgets.dirty || self.budgets.rates != core.settings.prices {
                self.budget_alert |= self.budgets.update(&self.data, &self.pricing, &core);
                self.remote_cached = None;
            }
        }
    }
    pub fn quota(&self, ui: &mut Ui, id: Uuid, report: &QuotaReport) {
        let Some(points) = self.data.quota.get(&id) else { return };
        let now = Utc::now();
        for w in report.state.counted_windows() {
            let Some(end) = w.reset_at else { continue };
            let hours = if w.kind() == crate::quota::WindowKind::FiveHour {
                5
            } else if w.kind() == crate::quota::WindowKind::Weekly {
                168
            } else {
                continue;
            };
            let start = end - Duration::hours(hours);
            if now < start || now >= end {
                continue;
            }
            let mut n = Counts::default();
            for &(t, v) in points {
                if (start.timestamp()..=now.timestamp()).contains(&t) {
                    n.add(v);
                }
            }
            ui.small(tr!(
                "stats.window",
                period = crate::i18n::relocalize(&w.label),
                turns = integer(n.turns),
                tokens = integer(n.tokens()),
                calls = integer(n.tools)
            ));
        }
    }
    pub fn week(&self) -> Option<[u64;7]> {
        self.today_tokens().map(|_|self.data.week)
    }

    // Web filters are per request: never change the active desktop report or expose
    // private dimensions, including through repeated guesses at an account name.
    pub(crate) fn web_report(&self, rates: &[Rate], privacy: bool, request: Value) -> Result<Value, &'static str> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Query {
            span: String,
            group: String,
            #[serde(default)]
            filters: [String; 4],
        }
        let query: Query = serde_json::from_value(request).map_err(|_| "invalid report")?;
        let span = match query.span.as_str() {
            "today" => 0, "7d" => 1, "30d" => 2, "90d" => 3, "year" => 4, "month" => 6,
            _ => return Err("invalid range"),
        };
        let by = match query.group.as_str() {
            "day" => 1, "week" => 2, "month" => 3, _ => return Err("invalid grouping"),
        };
        let today = Local::now().date_naive();
        if self.indexed != Some(today) { return Ok(serde_json::json!({"report":null})); }
        let mut filter = Filter { span, by, ..Default::default() };
        let mut choices: [Vec<String>; 4] = Default::default();
        for (i, requested) in query.filters.iter().enumerate() {
            if privacy && i != 0 { continue; }
            for item in &self.data.choices[i] {
                let label = crate::logs::mask_secrets(item);
                if !requested.is_empty() && &label == requested {
                    if !filter.selected[i].is_empty() { return Err("ambiguous filter"); }
                    filter.selected[i] = item.clone();
                }
                choices[i].push(label);
            }
            if !requested.is_empty() && filter.selected[i].is_empty() { return Err("unknown filter"); }
        }
        let range = filter.range(today).ok_or("invalid range")?;
        let report = Report::build(&self.data, &filter, |model, n| self.pricing.price(rates, model, n), range);
        Ok(serde_json::json!({"report":{
            "budgets":self.budgets.remote(privacy), "cache_difference":report.cache_savings(),
            "range":{"start":range.0,"end":range.1},"today_tokens":self.today_tokens(),
            "total":report.total.remote(),"previous":report.prior.remote(),"series":Report::remote_rows(&report.series),
            "choices":choices,"details":report.remote_details(privacy),"privacy":privacy,"skipped_files":self.data.skipped
        }}))
    }

    pub(crate) fn remote_snapshot(&mut self, rates: &[Rate], privacy: bool) -> Value {
        let today = Local::now().date_naive();
        let mut result = serde_json::json!({"today_tokens":self.today_tokens(),"week":self.week(),"report":null});
        if self.indexed != Some(today) { return result; }
        let Some(range) = self.filter.range(today) else { return result; };
        if let Some((filter, date, prices, private, report)) = &self.remote_cached
            && filter == &self.filter && *date == today && prices == rates && *private == privacy {
                result["report"] = report.clone();
                return result;
            }
        let report = Report::build(&self.data, &self.filter, |model, n| self.pricing.price(rates, model, n), range);
        let days: Vec<_> = report.days.iter().map(|(date, sum)| serde_json::json!({"date":date,"summary":sum.remote()})).collect();
        let heat: Vec<_> = report.heat.iter().map(|(&(weekday, hour), sum)| serde_json::json!({"weekday":weekday,"hour":hour,"summary":sum.remote()})).collect();
        let details = report.remote_details(privacy);
        let value = serde_json::json!({
            "budgets":self.budgets.remote(privacy), "cache_difference":report.cache_savings(),
            "range":{"start":range.0,"end":range.1},
            "group_by":(["hour","day","week","month","year"][self.filter.by]),
            "total":report.total.remote(),"previous":report.prior.remote(),
            "series":Report::remote_rows(&report.series),"previous_series":Report::remote_rows(&report.prior_series),
            "by_tool":details[0],"by_account":details[1],"by_model":details[2],"by_project":details[3],
            "days":days,"heatmap":heat,"active_seconds_by_hour":report.active_hours,
            "skipped_files":self.data.skipped,"privacy":privacy
        });
        self.remote_cached = Some((self.filter.clone(), today, rates.to_vec(), privacy, value.clone()));
        result["report"] = value;
        result
    }

    pub fn filter_day(&mut self, day:NaiveDate) {
        self.navigate(Filter{span:5,dates:[day.to_string(),day.to_string()],by:0,..default_filter()});
        self.page=0;
    }

    pub fn today_tokens(&self) -> Option<u64> {
        (self.indexed == Some(Local::now().date_naive())).then_some(self.data.today)
    }

    pub fn profile_tokens(&self, id: Uuid) -> Option<[u64; 3]> {
        self.today_tokens()?;
        self.data.usage.get(&id).copied()
    }

    pub fn session_cost(&self, path: &Path, rates: &[Rate]) -> Option<f64> {
        let rows = self.data.rows_by_session.get(&session_key(path))?;
        let mut total = Sum::default();
        for r in &self.data.rows[rows.clone()] {
            total.add(r, self.pricing.price(rates, &r.key[2], r.n));
        }
        total.value(COST)
    }

    pub fn filter_profile(&mut self, id: Uuid) {
        self.navigate(Filter { profile: Some(id), ..default_filter() });
        self.page = 3;
    }

    pub fn filter_session(&mut self, path: &Path) {
        let key = session_key(path);
        let mut filter = Filter { session: Some(key), ..default_filter() };
        if let Some(rows) = self.data.rows_by_session.get(&key) {
            filter.fit_session(&self.data.rows[rows.clone()]);
        } else {
            self.refresh_language = true;
        }
        self.navigate(filter);
        self.page = 0;
    }

    fn navigate(&mut self, filter: Filter) {
        if self.filter != filter {
            if self.back.len() >= 20 {
                self.back.remove(0);
            }
            self.back.push((std::mem::replace(&mut self.filter, filter), self.page));
        }
    }
}

fn default_filter() -> Filter {
    let today = Local::now().date_naive();
    Filter {
        by: 1,
        span: 1,
        dates: [(today - Duration::days(6)).to_string(), today.to_string()],
        ..Default::default()
    }
}

fn select(ui: &mut Ui, label: &str, i: &mut usize, list: &[&str]) {
    crate::ui_theme::labeled_combo(label).selected_text(list[*i]).show_index(ui, i, list.len(), |j| list[j]);
}

#[cfg(test)]
#[test]
fn remote_report_matches_desktop_and_respects_privacy() {
    let root = std::env::temp_dir();
    let paths = SessionScanPaths { vault_root: root.clone(), codex_home: root.clone(), claude_config: root.clone(), gemini_dir: root.clone() };
    let mut dash = Dashboard::new(paths, root, egui::Context::default());
    let now = Local::now();
    assert!(dash.remote_snapshot(&defaults(), false)["report"].is_null());
    dash.indexed = Some(now.date_naive());
    dash.data.rows.push(Row { time: now, session: 1, key: ["Codex".into(), "account".into(), "gpt-4o".into(), "project".into()], n: Counts { input: 1000, turns: 1, ..Default::default() } });
    dash.data.rows.push(Row { time: now, session: 2, key: ["Codex".into(), "account".into(), "unknown-model".into(), "project".into()], n: Counts { input: 500, ..Default::default() } });
    let value = dash.remote_snapshot(&defaults(), false);
    let report = &value["report"];
    assert_eq!(report["total"]["tokens"], 1500);
    assert_eq!(report["total"]["priced_tokens"], 1000);
    assert!(report["total"]["usd"].is_null());
    assert_eq!(report["by_account"][0]["name"], "account");
    assert_eq!(report["by_project"][0]["summary"]["sessions"], 2);
    assert_eq!(report["series"][0]["summary"]["tokens"], 1500);
    let private = dash.remote_snapshot(&defaults(), true);
    assert!(private["report"]["by_account"].is_null());
    assert!(private["report"]["by_model"].is_null());
    assert!(private["report"]["by_project"].is_null());
    assert!(!private.to_string().contains("\"account\""));
    for row in &dash.data.rows {
        for (choices, key) in dash.data.choices.iter_mut().zip(&row.key) {
            choices.insert(key.clone());
        }
    }
    let query = serde_json::json!({"span":"30d","group":"week","filters":["Codex","account","gpt-4o","project"]});
    let web = dash.web_report(&defaults(), false, query.clone()).unwrap();
    assert_eq!(web["report"]["total"]["tokens"], 1000);
    assert!(web["report"]["total"]["usd"].as_f64().is_some_and(|cost| cost > 0.0));
    assert_eq!(dash.filter.selected, ["", "", "", ""]);
    let private = dash.web_report(&defaults(), true, query).unwrap();
    assert_eq!(private["report"]["total"]["tokens"], 1500);
    assert!(!private.to_string().contains("\"account\""));
    assert!(private["report"]["details"][3].is_null());
    assert!(dash.web_report(&defaults(), false, serde_json::json!({"span":"invalid","group":"day"})).is_err());
    assert!(dash.web_report(&defaults(), false, serde_json::json!({"span":"7d","group":"day","filters":["x","","",""]})).is_err());
}

#[cfg(test)]
#[test]
fn report_exports() {
    let time = Local::now();
    let mut d = Data::default();
    d.rows.push(Row {
        time,
        session: 1,
        key: ["Codex".into(), "A".into(), "gpt-4o".into(), "x,\"y".into()],
        n: Counts { input: 10000, turns: 1, ..Default::default() },
    });
    let r = Report::build(&d, &Filter::default(), test_price, (time.date_naive(), time.date_naive()));
    let csv = String::from_utf8(r.bytes(false).unwrap()).unwrap();
    assert!(csv.contains("\"x,\"\"y\",1,1,0,10000,0,0,0,0,0,0.02500000"));
    let j: Value = serde_json::from_slice(&r.bytes(true).unwrap()).unwrap();
    assert_eq!(j[0]["metrics"]["input"], 10000);
    assert_eq!(j[0]["attribution"], "estimated");
    assert_eq!(j[0]["tokens"], 10000);
}

#[cfg(test)]
#[test]
fn previous_period_filters_coverage_and_heatmap() {
    let time = Local::now();
    let today = time.date_naive();
    let mut d = Data::default();
    for (days, session, model, n) in
        [(0, 1, "gpt-4o", 80), (0, 2, "custom", 20), (1, 1, "gpt-4o", 50), (2, 1, "gpt-4o", 40)]
    {
        d.rows.push(Row {
            time: time - Duration::days(days),
            session,
            key: ["Codex".into(), translate("stats.unknown").into(), model.into(), "demo".into()],
            n: Counts { input: n, turns: 1, ..Default::default() },
        });
    }
    let f = Filter { by: 1, ..Default::default() };
    let r = Report::build(&d, &f, test_price, (today, today));
    assert_eq!(r.total.n.tokens(), 100);
    assert_eq!(r.total.priced, 80);
    assert_eq!(r.total.value(COST), None);
    assert_eq!(r.prior.n.tokens(), 50);
    assert_eq!(r.prior_series[&today.to_string()].n.tokens(), 50);
    assert_eq!(r.days[&today].sessions.len(), 2);
    assert_eq!(r.heat.values().next().unwrap().n.turns, 2);
    let one = Report::build(&d, &Filter { session: Some(1), ..f }, test_price, (today, today));
    assert_eq!(one.total.n.tokens(), 80);
    assert!(one.total.value(COST).is_some());
    assert_eq!(one.prior.n.tokens(), 50);
    let j: Value = serde_json::from_slice(&one.bytes(true).unwrap()).unwrap();
    assert_eq!(j[0]["attribution"], "unknown");
}

#[cfg(test)]
#[test]
fn switching_sessions_navigation_and_estimates() {
    let path = PathBuf::from("rollout-test.jsonl");
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let now = Utc::now();
    let mut entry = Entry { tool: Some(ProviderId::Codex), model: "gpt-4o".into(), ..Default::default() };
    for (seconds, input) in [(4, 15), (1, 25)] {
        entry.record(now.timestamp() - seconds, Counts { input, ..Default::default() });
    }
    let switches = [(first, 6), (second, 2)].map(|(profile_id, s)| SwitchHistoryEntry {
        provider: ProviderId::Codex,
        profile_id,
        from: now - Duration::seconds(s),
        profile_name: Some("Work".into()),
    });
    let d =
        dataset(Index::from([(path.clone(), entry)]), switches.to_vec(), HashMap::new(), HashMap::new());
    let id = session_key(&path);
    assert!(d.mixed.contains(&id));
    assert_eq!(d.usage[&first][1], 15);
    assert_eq!(d.usage[&second][1], 25);
    let mut dash = Dashboard::new(
        SessionScanPaths {
            vault_root: PathBuf::new(),
            codex_home: PathBuf::new(),
            claude_config: PathBuf::new(),
            gemini_dir: PathBuf::new(),
        },
        PathBuf::new(),
        egui::Context::default(),
    );
    assert!(dash.today_tokens().is_none());
    dash.data = d;
    dash.indexed = Some(Local::now().date_naive());
    assert_eq!(dash.profile_tokens(second).unwrap()[2], 25);
    assert!(dash.session_cost(&path, &[]).is_none());
    assert!((dash.session_cost(&path, &defaults()).unwrap() - 0.0001).abs() < 1e-12);
    dash.filter_session(&path);
    assert_eq!(dash.filter.session, Some(id));
    assert_eq!(dash.filter.span, 5);
    dash.filter_profile(second);
    assert_eq!(dash.back.last().unwrap().0.session, Some(id));
    let range = dash.filter.range(Local::now().date_naive()).unwrap();
    let r = Report::build(&dash.data, &dash.filter, test_price, range);
    assert_eq!(r.total.n.tokens(), 25);
    assert_eq!(r.total.sessions.len(), 1);
    let j: Value = serde_json::from_slice(&r.bytes(true).unwrap()).unwrap();
    assert_eq!(j[0]["attribution"], "mixed");
}

#[cfg(test)]
fn test_price(model: &str, counts: Counts) -> Option<f64> {
    pricing::price(&defaults(), None, model, counts)
}

#[cfg(test)]
#[test]
fn isolated_homes_ignore_unrelated_global_switches() {
    let root = fsutil::TestDir::new();
    let id = Uuid::new_v4();
    let other = Uuid::new_v4();
    let instances_dir = root.0.join("instances");
    let home = instances_dir.join(Uuid::new_v4().to_string());
    let path = home.join("projects/demo/session.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let marker = serde_json::json!({"profile_id":id,"provider":ProviderId::Claude});
    fs::write(home.join("aiswitching.json"), marker.to_string()).unwrap();
    let ignored = instances_dir.join("not-an-instance");
    fs::create_dir(&ignored).unwrap();
    fs::write(ignored.join("aiswitching.json"), marker.to_string()).unwrap();
    assert_eq!(instances(&root.0), vec![(home, ProviderId::Claude, id)]);
    fs::write(
        &path,
        serde_json::json!({
            "timestamp":Utc::now().to_rfc3339(),"type":"assistant",
            "message":{"usage":{"input_tokens":8,"output_tokens":2}}
        })
        .to_string(),
    )
    .unwrap();
    let paths = SessionScanPaths {
        vault_root: root.0.clone(),
        codex_home: root.0.join("codex"),
        claude_config: root.0.join("claude"),
        gemini_dir: root.0.join("agy"),
    };
    let (files, isolated) = discover(&paths);
    let idx = index(&root.0.join("cache.json"), files, |_, _| {}).unwrap();
    let global = SwitchHistoryEntry {
        provider: ProviderId::Claude,
        profile_id: other,
        profile_name: None,
        from: Utc::now() - Duration::days(1),
    };
    let d = dataset(idx, vec![global], HashMap::new(), isolated);
    assert_eq!(d.usage[&id][1], 10);
    assert!(!d.usage.contains_key(&other));
    assert_eq!(d.paths[&session_key(&path)], path);
}

#[cfg(test)]
impl Dashboard {
    pub fn shot_page(&mut self, page: usize) {
        self.page = page;
    }
    pub fn seed_shots(&mut self) {
        let today = Local::now();
        for (day, units) in [9, 7, 12, 6, 5, 10, 8, 4, 5, 6, 7, 4, 8, 3]
            .into_iter()
            .enumerate()
        {
            for n in 0..units {
                let key = [
                    ["Claude Code", "Codex", "Antigravity"][n % 3],
                    "demo@example.test",
                    "gpt-4o",
                    ["AISwitching", "demo-store", "docs"][n % 3],
                ]
                .map(String::from);
                for (choices, value) in self.data.choices.iter_mut().zip(&key) {
                    choices.insert(value.clone());
                }
                self.data.rows.push(Row {
                    time: today - Duration::days(day as i64),
                    session: (day * 100 + n) as u64,
                    key,
                    n: Counts {
                        input: 752000,
                        output: 139000,
                        turns: 4,
                        seconds: 190,
                        ..Default::default()
                    },
                });
            }
        }
        self.indexed = Some(today.date_naive());
    }
}

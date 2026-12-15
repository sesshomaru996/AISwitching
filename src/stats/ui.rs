use crate::i18n::t as translate;
use super::*;
use crate::{AppCore, quota::{QuotaReport, QuotaState}};
use eframe::egui::{self, Color32, Ui};
use std::{
    collections::{HashMap, BTreeSet},
    sync::{Arc, Mutex, mpsc},
};
use uuid::Uuid;
use chrono::NaiveDate;


fn dimensions() -> [&'static str; 4] {
    [translate("stats.tool"), translate("stats.profile"), translate("stats.model"), translate("stats.project")]
}
fn metrics() -> [&'static str; 10] {
    [translate("stats.sessions"), translate("stats.turns"), translate("stats.calls"), translate("stats.input"), translate("stats.output"),
translate("stats.cache_read"), translate("stats.cache_write"), translate("stats.reason"), translate("stats.duration"), "USD"]
}

pub fn editor(ui: &mut Ui, rates: &mut Vec<Rate>) {
    ui.collapsing(translate("stats.prices"), |ui| {
        ui.label(translate("stats.estimate"));
        ui.small(translate("stats.prices_help"));
        let mut remove = None;
        egui::ScrollArea::horizontal().show(ui, |ui| {
            egui::Grid::new("prices").striped(true).show(ui, |ui| {
                for label in
                    [translate("stats.prefix"), translate("stats.input"), translate("stats.output"), translate("stats.read"), translate("stats.write")] {
                    ui.strong(label);
                }
                ui.end_row();
                for (i, r) in rates.iter_mut().enumerate() {
                    ui.add(egui::TextEdit::singleline(&mut r.prefix).desired_width(165.));
                    for p in &mut r.usd {
                        ui.add(egui::DragValue::new(p).speed(0.01).range(0.0..=1e9).max_decimals(6));
                    }
                    if ui.small_button(translate("stats.remove")).clicked() { remove = Some(i); }
                    ui.end_row();
                }
            });
        });
        if let Some(i) = remove { rates.remove(i); }
        if ui.button(translate("stats.add")).clicked() {
            rates.push(Rate { prefix: String::new(), usd: [0.; 4] });
        }
    });
}

#[derive(Default)]
struct Data {
    skipped: usize,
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

fn dataset(index: Index, mut switches: Vec<SwitchHistoryEntry>,
    names: HashMap<Uuid, String>) -> Data {
    let mut d = Data::default();
    switches.sort_by_key(|s| s.from);
    let name =
        |s: &SwitchHistoryEntry|
        format!("{} · {}",names.get(&s.profile_id).or(s.profile_name.as_ref()).map(String::as_str).unwrap_or(translate("stats.unknown")),&s.profile_id.to_string()[..8]);
    let mut histories: HashMap<ProviderId, Vec<_>> = HashMap::new();
    for s in &switches {
        histories.entry(s.provider).or_default().push(s);
        d.marks.push((s.from.with_timezone(&Local),
        s.provider.display_name().into(), name(s)));
    }
    let workspace: BTreeMap<_, _> =
        index.values().flat_map(|e| e.workspaces.clone()).collect();
    let cutoff = Utc::now().timestamp() - 604800;
    for (path, e) in index {
        let Some(tool) = e.tool else { continue };
        let history =
            histories.get(&tool).map(Vec::as_slice).unwrap_or_default();
        let id =
            if tool == ProviderId::Agy {
            path.ancestors().nth(3).and_then(Path::file_name)
        } else {
            path.file_stem()
        }.and_then(|s| s.to_str()).unwrap_or("");
        let session = fingerprint(&format!("{}:{id}",tool.slug()));
        for b in e.rows() {
            let project =
                if b.project.is_empty() {
                workspace.get(id).unwrap_or(&e.project)
            } else { &b.project };
            let mut groups = BTreeMap::new();
            // Old hours normally need only their aggregate. Keep exact points
            // for quota, switch boundaries and non-integral local UTC offsets.
            let Some(&(first, _)) = b.points.first() else { continue };
            let start = first.div_euclid(3600) * 3600;
            let end = start + 3600;
            let aggregate = [(first, b.total)];
            let local_hour = |t| DateTime::<Utc>::from_timestamp(t, 0).map(|dt| dt.with_timezone(&Local).hour());
            let points = if end < cutoff && local_hour(start) == local_hour(end - 1)
            && history.partition_point(|s| s.from.timestamp() <= start)
            == history.partition_point(|s| s.from.timestamp() < end) {
                &aggregate[..]
            } else {
                &b.points[..]
            };
            for &(t, n) in points {
                let Some(time) =
                    DateTime::<Utc>::from_timestamp(t,
                0).map(|x| x.with_timezone(&Local)) else { continue };
                let i = history.partition_point(|s| s.from.timestamp() <= t);
                if i > 0 && t >= cutoff {
                    d.quota.entry(history[i - 1].profile_id).or_default().push((t, n));
                }
                groups.entry((time.date_naive(), time.hour(),
                i)).or_insert((time, Counts::default())).1.add(n);
            }
            for ((_, _, i), (time, n)) in groups {
                let mut key =
                    [tool.display_name().into(),
                if i == 0 { translate("stats.unknown").into() } else { name(history[i - 1]) },
                b.model.clone(), project.clone()];
                for (val, set) in key.iter_mut().zip(&mut d.choices) {
                    if val.is_empty() { *val = translate("stats.unknown").into(); }
                    set.insert(val.clone());
                }
                d.rows.push(Row { session, time, key, n });
            }
        }
    }
    d
}

enum Event { Progress(usize, usize), Done(anyhow::Result<Data>), }
#[derive(Default, PartialEq, Clone)]
struct Filter {
    by: usize,
    span: usize,
    dates: [String; 2],
    selected: [String; 4],
}

impl Filter {
    fn range(&self, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
        let start =
            match self.span {
            0 => today,
            1 => today - Duration::days(6),
            2 => today - Duration::days(29),
            3 => today - Duration::days(89),
            4 => today.with_ordinal(1)?,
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
}

impl Sum {
    fn add(&mut self, r: &Row, cost: Option<f64>) {
        self.sessions.insert(r.session);
        self.n.add(r.n);
        if let Some(x) = cost {
            self.cost += x;
        } else if r.n.tokens() > 0 ||
            r.key[0] == ProviderId::Agy.display_name() {
            self.unknown = true;
        }
    }
    fn values(&self) -> [f64; 10] {
        let n = self.n;
        [self.sessions.len() as f64, n.turns as f64, n.tools as f64,
        n.input as f64, n.output as f64, n.read as f64,
        n.write as f64, n.reason as f64, n.seconds as f64, self.cost]
    }
    fn label(&self, i: usize) -> String {
        if i == 9 {
            if self.unknown || self.n.tokens() == 0 {
                translate("stats.unknown").into()
            } else { format!("{:.4} USD",self.cost) }
        } else if i == 8 {
            format!("{:02}:{:02}:{:02}", self.n.seconds/3600, self.n.seconds/60%60, self.n.seconds%60)
        } else { format!("{:.0}",self.values()[i]) }
    }
}

#[derive(Default)]
struct Report {
    total: Sum,
    series: BTreeMap<String, Sum>,
    details: [BTreeMap<String, Sum>; 4],
    export: BTreeMap<(String, [String; 4]), Sum>,
    heat: [[u64; 24]; 7],
    marks: Vec<(String, String)>,
}

impl Report {
    fn build(data: &Data, f: &Filter, rates: &[Rate],
        range: (NaiveDate, NaiveDate)) -> Self {
        let mut out = Self::default();
        let within =
            |t: DateTime<Local>|
            (range.0..=range.1).contains(&t.date_naive());
        for r in &data.rows {
            if !within(r.time) ||
                f.selected.iter().zip(&r.key).any(|(a, b)|
                !a.is_empty() && a != b) {
                continue;
            }
            let cost = price(rates, &r.key[2], r.n);
            out.total.add(r, cost);
            let p = period(r.time, f.by);
            out.series.entry(p.clone()).or_default().add(r, cost);
            out.export.entry((p, r.key.clone())).or_default().add(r, cost);
            for (map, k) in out.details.iter_mut().zip(&r.key) {
                map.entry(k.clone()).or_default().add(r, cost);
            }
            out.heat[r.time.weekday().num_days_from_monday() as usize][r.time.hour() as usize] += r.n.turns;
        }
        for (t, tool, account) in &data.marks {
            if within(*t) &&
                (f.selected[0].is_empty() || &f.selected[0] == tool) &&
                (f.selected[1].is_empty() || &f.selected[1] == account) {
                out.marks.push((period(*t, f.by),
                format!("{} · {tool} → {account}",t.format("%d/%m/%Y %H:%M"))));
            }
        }
        out
    }
    fn bytes(&self, json: bool) -> anyhow::Result<Vec<u8>> {
        let mut csv =
            String::from("\u{feff}period,tool,profile,model,project,sessions,turns,tools,input,output,cache_read,cache_write,reasoning,seconds,usd\r\n");
        let mut rows = Vec::new();
        for ((p, k), s) in &self.export {
            let cost = (!s.unknown && s.n.tokens() > 0).then_some(s.cost);
            if json {
                rows.push(serde_json::json!({"period":p,"tool":k[0],"profile":k[1],"model":k[2],"project":k[3],"sessions":s.sessions.len(),"metrics":s.n,"usd":cost}));
            } else {
                csv += &quote(p);
                for v in k { csv += &format!(",{}",quote(v)); }
                for v in &s.values()[..9] { csv += &format!(",{v:.0}"); }
                csv +=
                    &format!(",{}\r\n",cost.map(|x|format!("{x:.8}")).unwrap_or_default());
            }
        }
        Ok(if json {
            serde_json::to_vec_pretty(&rows)?
        } else { csv.into_bytes() })
    }
}

pub struct Dashboard {
    paths: SessionScanPaths,
    root: PathBuf,
    ctx: egui::Context,
    rx: Option<mpsc::Receiver<Event>>,
    status: String,
    refresh_language: bool,
    data: Data,
    filter: Filter,
    cached: Option<(Filter, NaiveDate, Vec<Rate>)>,
    report: Report,
    metric: usize,
    dim: usize,
    sort: usize,
    desc: bool,
}

impl Dashboard {
    pub fn new(paths: SessionScanPaths, root: PathBuf, ctx: egui::Context)
        -> Self {
        let today = Local::now().date_naive();
        Self {
            paths,
            root,
            ctx,
            rx: None,
            status: String::new(),
            refresh_language: false,
            data: Data::default(),
            filter: Filter {
                by: 1,
                span: 2,
                dates: [(today - Duration::days(29)).to_string(),
                today.to_string()],
                    ..Default::default()
            },
            cached: None,
            report: Report::default(),
            metric: 1,
            dim: 0,
            sort: 1,
            desc: true,
        }
    }
    fn start(&mut self, core: &Arc<Mutex<AppCore>>) {
        let (switches, names) =
            {
            let c = core.lock().unwrap();
            (c.vault.switch_history().to_vec(),
            c.vault.profiles().iter().map(|p|
                (p.id, p.name.clone())).collect())
        };
        let paths = self.paths.clone();
        let cache = self.root.join("stats_index.json");
        let ctx = self.ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.status = translate("stats.search").into();
        std::thread::spawn(move || {
            let files = discover(&paths);
            let count = files.len();
            let result =
                index(&cache, files,
            |i, m| {
                let _ = tx.send(Event::Progress(i, m));
                ctx.request_repaint();
            }).map(|idx| {
                let skipped = count - idx.len();
                Data { skipped, ..dataset(idx, switches, names) }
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
        if self.rx.is_none() && (self.status.is_empty() || self.refresh_language) {
            self.refresh_language = false;
            self.start(core);
        }
        while let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(Event::Progress(i, m)) =>
                    self.status = tr!("stats.index", current = i, total = m),
                Ok(Event::Done(result)) => {
                    self.rx = None;
                    match result {
                        Ok(data) => {
                            self.data = data;
                            self.cached = None;
                            self.status =
                                tr!("stats.updated", time = Local::now().format("%H:%M:%S"), count = self.data.skipped);
                        }
                        Err(e) => self.status = tr!("stats.index_error", error = e),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => {
                    self.rx = None;
                    self.status = translate("stats.interrupted").into();
                }
            }
        }
    }
    pub fn quota(&self, ui: &mut Ui, id: Uuid, report: &QuotaReport) {
        let QuotaState::Ok { windows, .. } = &report.state else { return };
        let Some(points) = self.data.quota.get(&id) else { return };
        let now = Utc::now();
        for w in windows {
            let Some(end) = w.reset_at else { continue };
            let hours =
                if crate::quota::is_five_hour_label(&w.label) {
                5
            } else if crate::quota::is_seven_day_label(&w.label)
            {
                168
            } else { continue };
            let start = end - Duration::hours(hours);
            if w.disabled || now < start || now >= end { continue; }
            let mut n = Counts::default();
            for &(t, v) in points {
                if (start.timestamp()..=now.timestamp()).contains(&t) {
                    n.add(v);
                }
            }
            ui.small(tr!("stats.window", period = crate::i18n::relocalize(&w.label), turns = n.turns, tokens = n.tokens(), calls = n.tools));
        }
    }
    pub fn show(&mut self, ui: &mut Ui, core: &Arc<Mutex<AppCore>>) {
        ui.horizontal_wrapped(|ui| {
            ui.heading(translate("stats.title"));
            if ui.add_enabled(self.rx.is_none(),
            egui::Button::new(translate("stats.refresh"))).clicked() {
                self.start(core);
            }
            if self.rx.is_some() { ui.spinner(); }
            ui.small(&self.status);
        });
        egui::ScrollArea::vertical().id_salt("analytics").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                select(ui, translate("stats.group"), &mut self.filter.by,
                &[translate("stats.hour"), translate("stats.day"), translate("stats.week"), translate("stats.month"), translate("stats.year")]);
                select(ui, translate("stats.period"), &mut self.filter.span,
                &[translate("stats.today"), translate("stats.days7"), translate("stats.days30"), translate("stats.days90"), translate("stats.this_year"),
                translate("stats.custom")]);
                if self.filter.span == 5 {
                    for s in &mut self.filter.dates {
                        ui.add(egui::TextEdit::singleline(s).desired_width(92.).hint_text(translate("stats.date_hint")));
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (i, s) in self.filter.selected.iter_mut().enumerate() {
                    egui::ComboBox::from_id_salt(("filters",
                        i)).selected_text(if s.is_empty() {
                        dimensions()[i]
                    } else {
                        s.as_str()
                    }).width(132.).show_ui(ui, |ui| {
                        ui.selectable_value(s, String::new(),
                            tr!("stats.all", dimension = dimensions()[i]));
                        for v in &self.data.choices[i] {
                            ui.selectable_value(s, v.clone(), v);
                        }
                    });
                }
            });
            let today = Local::now().date_naive();
            let Some(range) =
                self.filter.range(today) else {
                ui.colored_label(Color32::LIGHT_RED,
                    translate("stats.date_error"));
                return
            };
            let key =
                (self.filter.clone(), today,
            core.lock().unwrap().settings.prices.clone());
            if self.cached.as_ref() != Some(&key) {
                self.report =
                    Report::build(&self.data, &self.filter, &key.2, range);
                self.cached = Some(key);
            }
            let r = &self.report;
            ui.horizontal_wrapped(|ui| {
                ui.small(tr!("stats.range", start = range.0, end = range.1));
                for ext in ["CSV", "JSON"] {
                    if ui.button(tr!("stats.export", ext = ext)).clicked() {
                        let path =
                            self.root.join(format!("stats-{}.{}",Local::now().format("%Y%m%d-%H%M%S-%f"),ext.to_lowercase()));
                        self.status =
                            match r.bytes(ext == "JSON").and_then(|b| fsutil::atomic_write(&path, &b)) {
                            Ok(()) => tr!("stats.saved", path = path.display()),
                            Err(e) => tr!("stats.export_error", error = e),
                        };
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (i, label) in metrics().iter().enumerate() {
                    ui.group(|ui| {
                        ui.set_min_width(108.);
                        ui.small(*label);
                        ui.heading(r.total.label(i));
                    });
                }
            });
            ui.small(tr!("stats.avg", seconds = r.total.n.seconds / r.total.sessions.len().max(1) as u64));
            ui.small(translate("stats.estimate"));
            ui.small(translate("stats.agy_note"));
            ui.separator();
            select(ui, translate("stats.chart"), &mut self.metric, &metrics()[..9]);
            chart(ui, r, self.metric);
            ui.collapsing(tr!("stats.marks", count = r.marks.len()),
                |ui| { for (_, s) in &r.marks { ui.label(s); } });
            ui.separator();
            select(ui, translate("stats.detail"), &mut self.dim, &dimensions());
            let mut rows: Vec<_> = r.details[self.dim].iter().collect();
            rows.sort_by(|(a, x), (b, y)|
                {
                let cmp =
                    if self.sort == 10 {
                    a.cmp(b)
                } else {
                    x.values()[self.sort].total_cmp(&y.values()[self.sort])
                };
                if self.desc { cmp.reverse() } else { cmp }
            });
            egui::ScrollArea::horizontal().id_salt("details").show(ui, |ui| {
                egui::Grid::new("stats_table").striped(true).show(ui, |ui| {
                    for i in [10, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9] {
                        let label = if i == 10 { dimensions()[self.dim] } else { metrics()[i] };
                        let suffix =
                            if self.sort != i {
                            ""
                        } else if self.desc { " ↓" } else { " ↑" };
                        if ui.button(format!("{label}{suffix}")).clicked() {
                            self.desc = self.sort != i || !self.desc;
                            self.sort = i;
                        }
                    }
                    ui.end_row();
                    for (name, s) in rows {
                        ui.label(name);
                        for i in 0..10 { ui.label(s.label(i)); }
                        ui.end_row();
                    }
                });
            });
            for i in [3, 2] {
                ui.strong(tr!("stats.top", dimension = dimensions()[i]));
                let mut items: Vec<_> = r.details[i].iter().collect();
                items.sort_by_key(|(_, s)| std::cmp::Reverse(s.n.turns));
                for (k, s) in items.into_iter().take(5) {
                    ui.label(tr!("stats.item", turns = s.n.turns, tokens = s.n.tokens(), name = k));
                }
            }
            heatmap(ui, &r.heat);
        });
    }
}

fn select(ui: &mut Ui, label: &str, i: &mut usize, list: &[&str]) {
    egui::ComboBox::from_label(label).selected_text(list[*i]).show_index(ui,
        i, list.len(), |j| list[j]);
}

fn chart(ui: &mut Ui, r: &Report, i: usize) {
    if r.series.is_empty() {
        ui.label(translate("stats.empty"));
        return;
    }
    let max = r.series.values().map(|s| s.values()[i]).fold(1., f64::max);
    ui.small(tr!("stats.peak", peak = format!("{max:.0}")));
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 135.),
        egui::Sense::hover());
    let p = ui.painter();
    let step = rect.width() / r.series.len() as f32;
    let marks: HashSet<_> = r.marks.iter().map(|m| &m.0).collect();
    for (j, (label, s)) in r.series.iter().enumerate() {
        let x = rect.left() + step * j as f32;
        let h = rect.height() * (s.values()[i] / max) as f32;
        let hover =
            response.hover_pos().is_some_and(|pos|
            pos.x >= x && pos.x < x + step);
        p.rect_filled(egui::Rect::from_min_size(egui::pos2(x,
        rect.bottom() - h), egui::vec2((step * 0.85).min(64.), h)),
        1.,
        if hover {
            Color32::LIGHT_BLUE
        } else { crate::branding::VIOLET });
        if marks.contains(label) {
            p.vline(x, rect.y_range(), (1., Color32::GOLD));
        }
        if hover {
            response.clone().on_hover_text(format!("{label} · {}: {}",metrics()[i],s.label(i)));
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.small(r.series.first_key_value().unwrap().0);
        ui.small("→");
        ui.small(r.series.last_key_value().unwrap().0);
    });
}

fn heatmap(ui: &mut Ui, heat: &[[u64; 24]; 7]) {
    ui.strong(translate("stats.hourly"));
    let max = (*heat.iter().flatten().max().unwrap()).max(1) as f32;
    let width = ((ui.available_width() - 42.) / 24.).clamp(3., 32.);
    for (i, row) in heat.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.;
            let day = [translate("stats.mon"), translate("stats.tue"), translate("stats.wed"), translate("stats.thu"), translate("stats.fri"), translate("stats.sat"), translate("stats.sun")][i];
            ui.add_sized([28., 16.], egui::Label::new(day));
            for (j, n) in row.iter().enumerate() {
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(width, 16.),
                    egui::Sense::hover());
                ui.painter().rect_filled(rect.shrink(1.), 2.,
                    crate::branding::VIOLET.gamma_multiply(0.18 + 0.82 * (*n as f32 / max).sqrt()));
                resp.on_hover_text(tr!("stats.cell", day = day, hour = format!("{j:02}"), turns = n));
            }
        });
    }
}

#[cfg(test)]
#[test]
fn report_exports() {
    let time = Local::now();
    let mut d = Data::default();
    d.rows.push(Row {
        time,
        session: 1,
        key: ["Codex".into(), "A".into(), "gpt-4o".into(),
        "x,\"y".into()],
        n: Counts { input: 100, turns: 1, ..Default::default() },
    });
    let r =
        Report::build(&d, &Filter::default(), &defaults(),
    (time.date_naive(), time.date_naive()));
    let csv = String::from_utf8(r.bytes(false).unwrap()).unwrap();
    assert!(csv.contains("\"x,\"\"y\",1,1,0,100,0,0,0,0,0,0.00025000"));
    let j: Value = serde_json::from_slice(&r.bytes(true).unwrap()).unwrap();
    assert_eq!(j[0]["metrics"]["input"],100);
}

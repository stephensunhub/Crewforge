//! 用量页的数据：同一套筛选条件下的概览指标、趋势、热力图、分维度统计和分页的调用明细。
//! 数据来自应用事件里每次执行结束时记下的数字，缺失的当“未知”，不当 0，也不估算。
//!
//! 字段名沿用页面原有的叫法：“员工”一栏放角色，“任务”一栏放需求或对话。

use anyhow::Result;
use crewforge_engine::provider::claude::ModelUse;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Totals {
    pub turns: u64,
    /// CLI 报告本轮出错的次数
    pub errors: u64,
    pub cost_usd: f64,
    /// 其中有费用数据的轮数（其余为未知）
    pub turns_with_cost: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub turns_with_tokens: u64,
    pub duration_ms: u64,
    pub turns_with_duration: u64,
    /// Copilot 计量：高级请求数（Copilot 没有 token 和美元费用）
    pub premium_requests: f64,
}

impl Totals {
    /// 以原始数据累加一次调用（用量页使用）：缺失的数据是“未知”，不当成 0。
    pub fn add_call(&mut self, cost: Option<f64>, tokens: [Option<u64>; 4], duration: Option<u64>, is_error: bool, premium: Option<f64>) {
        self.turns += 1;
        self.errors += is_error as u64;
        if let Some(c) = cost {
            self.cost_usd += c;
            self.turns_with_cost += 1;
        }
        if tokens.iter().any(Option::is_some) {
            self.turns_with_tokens += 1;
        }
        self.input_tokens += tokens[0].unwrap_or(0);
        self.output_tokens += tokens[1].unwrap_or(0);
        self.cache_read_tokens += tokens[2].unwrap_or(0);
        self.cache_creation_tokens += tokens[3].unwrap_or(0);
        self.premium_requests += premium.unwrap_or(0.0);
        if let Some(d) = duration {
            self.duration_ms += d;
            self.turns_with_duration += 1;
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Group {
    pub key: String,
    pub label: String,
    pub totals: Totals,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Latency {
    pub p50_ms: Option<u64>,
    pub p95_ms: Option<u64>,
    pub avg_ttft_ms: Option<f64>,
    pub ttft_samples: u64,
}

/// 距 1970-01-01 的天数 → "YYYY-MM-DD"（公历，Howard Hinnant 算法），避免引入日期库。
pub fn days_to_ymd(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageFilter {
    /// 时间范围（毫秒）；since 为空表示不限起点
    pub since: Option<i64>,
    pub until: Option<i64>,
    /// 执行引擎：claude | copilot | codex | antigravity
    pub provider: Option<String>,
    pub employee_id: Option<String>,
    pub project_id: Option<String>,
    pub model: Option<String>,
    pub purpose: Option<String>,
    /// ok | error
    pub status: Option<String>,
}

/// 一次调用（一次 `turn_result`）及其所属的员工、项目、任务或会议。
#[derive(Debug, Clone, Serialize)]
pub struct CallRec {
    pub event_id: i64,
    pub ts: i64,
    pub session_id: Option<String>,
    pub employee_id: String,
    pub employee: String,
    pub project_id: String,
    pub project: String,
    pub purpose: String,
    pub purpose_label: String,
    pub task_id: Option<String>,
    pub meeting_id: Option<String>,
    /// 任务或会议标题
    pub subject: String,
    pub provider: String,
    pub models: Vec<ModelUse>,
    /// 没有按模型拆分的数据（如 Copilot）时的单个模型名
    pub model: Option<String>,
    pub cost_usd: Option<f64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
    pub premium_requests: Option<f64>,
    pub duration_ms: Option<u64>,
    pub ttft_ms: Option<u64>,
    pub is_error: bool,
    pub subtype: String,
}

impl CallRec {
    fn model_names(&self) -> Vec<String> {
        if !self.models.is_empty() {
            self.models.iter().map(|m| m.model.clone()).collect()
        } else {
            self.model.clone().into_iter().collect()
        }
    }

    /// 把这次调用折进 Totals（缺失的数据是“未知”，不当成 0）。
    fn totals(&self) -> Totals {
        let mut t = Totals::default();
        t.add_call(self.cost_usd, [self.input_tokens, self.output_tokens, self.cache_read_tokens, self.cache_creation_tokens], self.duration_ms, self.is_error, self.premium_requests);
        t
    }
}

fn merge(into: &mut Totals, o: &Totals) {
    into.turns += o.turns;
    into.errors += o.errors;
    into.cost_usd += o.cost_usd;
    into.turns_with_cost += o.turns_with_cost;
    into.input_tokens += o.input_tokens;
    into.output_tokens += o.output_tokens;
    into.cache_read_tokens += o.cache_read_tokens;
    into.cache_creation_tokens += o.cache_creation_tokens;
    into.turns_with_tokens += o.turns_with_tokens;
    into.duration_ms += o.duration_ms;
    into.turns_with_duration += o.turns_with_duration;
    into.premium_requests += o.premium_requests;
}

#[derive(Debug, Clone, Serialize)]
pub struct SeriesPoint {
    pub label: String,
    pub ts: i64,
    pub totals: Totals,
}

#[derive(Debug, Clone, Serialize)]
pub struct UsageOverview {
    pub summary: Totals,
    /// hour | day
    pub granularity: String,
    pub series: Vec<SeriesPoint>,
    /// 最近 53 周的每日汇总（只受“非时间”的筛选影响），用于热力图
    pub heatmap: Vec<SeriesPoint>,
    pub latency: Latency,
    /// 各引擎的汇总（不受引擎筛选影响，用于引擎切换按钮上的数字）
    pub providers: Vec<Group>,
    /// 筛选条件下出现过的模型、员工、项目（供筛选菜单用，不受对应维度筛选影响）
    pub models: Vec<Group>,
    pub employees: Vec<Group>,
    pub projects: Vec<Group>,
    /// 速度（输出 token / 秒）的中位数，只算有耗时和输出的调用
    pub median_speed: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UsagePage {
    pub total: usize,
    pub rows: Vec<CallRec>,
}

/// 应用筛选。`skip` 指明忽略哪一个维度的筛选（用于各筛选菜单自己的选项统计）。
fn filtered(recs: &[CallRec], f: &UsageFilter, skip: &str) -> Vec<CallRec> {
    recs.iter()
        .filter(|r| skip == "provider" || f.provider.as_ref().is_none_or(|x| &r.provider == x))
        .filter(|r| skip == "employee" || f.employee_id.as_ref().is_none_or(|x| &r.employee_id == x))
        .filter(|r| skip == "project" || f.project_id.as_ref().is_none_or(|x| &r.project_id == x))
        .filter(|r| skip == "model" || f.model.as_ref().is_none_or(|x| r.model_names().contains(x)))
        .filter(|r| f.purpose.as_ref().is_none_or(|x| &r.purpose == x))
        .filter(|r| match f.status.as_deref() { Some("ok") => !r.is_error, Some("error") => r.is_error, _ => true })
        .cloned()
        .collect()
}

fn provider_label(provider: &str) -> String {
    match provider {
        "copilot" => "GitHub Copilot",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        _ => "Claude Code",
    }
    .into()
}

fn group_by(recs: &[CallRec], per_model: bool, key: impl Fn(&CallRec) -> Vec<(String, String)>) -> Vec<Group> {
    let mut m: HashMap<String, (String, Totals)> = HashMap::new();
    for r in recs {
        let keys = key(r);
        let whole = r.totals();
        for (k, label) in keys {
            let e = m.entry(k.clone()).or_insert_with(|| (label, Totals::default()));
            // 按模型拆分时用该模型自己的用量；其他维度用整次调用
            match r.models.iter().find(|x| per_model && x.model == k) {
                Some(mu) => {
                    let mut t = Totals::default();
                    t.add_call(mu.cost_usd, [Some(mu.input), Some(mu.output), Some(mu.cache_read), Some(mu.cache_creation)], None, r.is_error, None);
                    merge(&mut e.1, &t);
                }
                _ => merge(&mut e.1, &whole),
            }
        }
    }
    let mut v: Vec<Group> = m.into_iter().map(|(key, (label, totals))| Group { key, label, totals }).collect();
    v.sort_by(|a, b| b.totals.turns.cmp(&a.totals.turns).then(b.totals.cost_usd.partial_cmp(&a.totals.cost_usd).unwrap_or(std::cmp::Ordering::Equal)).then(a.label.cmp(&b.label)));
    v
}

/// 时间范围内的记录（all）和最近 53 周的记录（heat_all）汇总成概览。记录从哪里读由调用方决定。
pub fn overview_of(all: Vec<CallRec>, heat_all: Vec<CallRec>, f: &UsageFilter, tz_offset_minutes: i64, now: i64) -> UsageOverview {
        let recs = filtered(&all, f, "");
        let mut summary = Totals::default();
        let mut durations = Vec::new();
        let mut speeds = Vec::new();
        let (mut ttft_sum, mut ttft_n) = (0u64, 0u64);
        for r in &recs {
            merge(&mut summary, &r.totals());
            if let Some(d) = r.duration_ms { durations.push(d); }
            if let (Some(d), Some(o)) = (r.duration_ms, r.output_tokens) { if d > 0 && o > 0 { speeds.push(o as f64 / (d as f64 / 1000.0)); } }
            if let Some(t) = r.ttft_ms { ttft_sum += t; ttft_n += 1; }
        }
        durations.sort_unstable();
        speeds.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let pick = |q: f64| if durations.is_empty() { None } else { Some(durations[(((durations.len() - 1) as f64) * q).round() as usize]) };

        // 趋势
        let end = f.until.unwrap_or(now).min(now.max(f.until.unwrap_or(0)));
        let start = f.since.or_else(|| recs.iter().map(|r| r.ts).min()).unwrap_or(end);
        let hourly = end - start <= 2 * 86_400_000;
        let step = if hourly { 3_600_000 } else { 86_400_000 };
        let tz = tz_offset_minutes * 60_000;
        let bucket = |ts: i64| ((ts + tz).div_euclid(step)) * step - tz;
        let label = |b: i64| {
            let local = b + tz;
            let day = days_to_ymd(local.div_euclid(86_400_000));
            if hourly { format!("{} {:02}:00", &day[5..], local.rem_euclid(86_400_000) / 3_600_000) } else { day }
        };
        let mut buckets: BTreeMap<i64, Totals> = BTreeMap::new();
        let mut b = bucket(start);
        let last = bucket(end);
        while b <= last && buckets.len() < 800 {
            buckets.insert(b, Totals::default());
            b += step;
        }
        for r in &recs {
            merge(buckets.entry(bucket(r.ts)).or_default(), &r.totals());
        }
        let series = buckets.into_iter().map(|(ts, totals)| SeriesPoint { label: label(ts), ts, totals }).collect();

        // 热力图：最近 53 周，只受非时间筛选影响
        let heat_recs = filtered(&heat_all, &UsageFilter { since: None, until: None, ..f.clone() }, "");
        let mut days: BTreeMap<i64, Totals> = BTreeMap::new();
        let day_bucket = |ts: i64| (ts + tz).div_euclid(86_400_000) * 86_400_000 - tz;
        for r in &heat_recs {
            merge(days.entry(day_bucket(r.ts)).or_default(), &r.totals());
        }
        let heatmap = days.into_iter().map(|(ts, totals)| SeriesPoint { label: days_to_ymd((ts + tz).div_euclid(86_400_000)), ts, totals }).collect();

        let providers = group_by(&filtered(&all, f, "provider"), false, |r| vec![(r.provider.clone(), provider_label(&r.provider))]);
        let models = group_by(&filtered(&all, f, "model"), true, |r| {
            let names = r.model_names();
            if names.is_empty() { vec![("unknown".into(), "（未记录模型）".into())] } else { names.into_iter().map(|n| (n.clone(), n)).collect() }
        });
        let employees = group_by(&filtered(&all, f, "employee"), false, |r| vec![(r.employee_id.clone(), r.employee.clone())]);
        let projects = group_by(&filtered(&all, f, "project"), false, |r| vec![(r.project_id.clone(), if r.project.is_empty() { "（未归属项目）".into() } else { r.project.clone() })]);
        UsageOverview {
            summary, granularity: if hourly { "hour" } else { "day" }.into(), series, heatmap,
            latency: Latency { p50_ms: pick(0.5), p95_ms: pick(0.95), avg_ttft_ms: (ttft_n > 0).then(|| ttft_sum as f64 / ttft_n as f64), ttft_samples: ttft_n },
            providers, models, employees, projects,
            median_speed: (!speeds.is_empty()).then(|| speeds[speeds.len() / 2]),
        }
}

/// 分维度统计：model | employee | project | purpose | provider。
pub fn stats_of(records: Vec<CallRec>, f: &UsageFilter, dim: &str) -> Result<Vec<Group>> {
        let recs = filtered(&records, f, "");
        Ok(match dim {
            "model" => group_by(&recs, true, |r| {
                let names = r.model_names();
                if names.is_empty() { vec![("unknown".into(), "（未记录模型）".into())] } else { names.into_iter().map(|n| (n.clone(), n)).collect() }
            }),
            "employee" => group_by(&recs, false, |r| vec![(r.employee_id.clone(), r.employee.clone())]),
            "project" => group_by(&recs, false, |r| vec![(r.project_id.clone(), if r.project.is_empty() { "（未归属项目）".into() } else { r.project.clone() })]),
            "purpose" => group_by(&recs, false, |r| vec![(r.purpose.clone(), r.purpose_label.clone())]),
            "provider" => group_by(&recs, false, |r| vec![(r.provider.clone(), provider_label(&r.provider))]),
            _ => anyhow::bail!("未知的统计维度：{dim}"),
        })
}

/// 分页的调用明细（records 要已经按时间倒序）。
pub fn calls_of(records: Vec<CallRec>, f: &UsageFilter, page: usize, page_size: usize) -> UsagePage {
    let recs = filtered(&records, f, "");
    let total = recs.len();
    UsagePage { total, rows: recs.into_iter().skip(page * page_size).take(page_size.clamp(1, 200)).collect() }
}

/// 新版流程的调用记录：来自应用数据目录的 events.jsonl。员工一栏是角色，任务一栏是需求。最新的在前。
pub fn records_from_files(events: &[crewforge_store::app::Event], projects: &[crewforge_store::app::Project], since: Option<i64>, until: Option<i64>) -> Vec<CallRec> {
    // 换算要看会话之前的执行，所以在按时间筛选之前做
    let mut events = events.to_vec();
    crate::spent::per_run(&mut events);
    let mut out: Vec<CallRec> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e.kind.as_str(), "run_finished" | "run_failed"))
        .filter(|(_, e)| since.is_none_or(|s| e.at >= s) && until.is_none_or(|u| e.at <= u))
        .map(|(index, e)| {
            let d = &e.data;
            let text = |k: &str| d[k].as_str().map(str::to_string);
            let number = |k: &str| d[k].as_u64();
            let project_id = e.project_id.clone().unwrap_or_default();
            let role = text("role").unwrap_or_default();
            let purpose = text("purpose").unwrap_or_else(|| "manual".into());
            let failed = e.kind == "run_failed";
            CallRec {
                event_id: index as i64 + 1,
                ts: e.at,
                session_id: text("session_id"),
                employee: match role.as_str() { "architect" => "架构师", "tester" => "测试", "developer" => "开发", _ => "（未知角色）" }.into(),
                employee_id: role,
                project: projects.iter().find(|p| p.id == project_id).map(|p| p.name.clone()).unwrap_or_default(),
                project_id,
                purpose_label: match purpose.as_str() { "design" => "设计", "review" => "复核", "check" => "核对", "cases" => "用例", "split" => "拆任务", "revise" => "按意见修改", "discuss" => "项目准备", "arch" => "架构会话", "compact" => "压缩会话", "setup" => "搭测试框架", "test" => "写测试", "implement" => "实现", "maps" => "更新地图", "vibe" => "对话", _ => "手动执行" }.into(),
                purpose,
                task_id: None,
                meeting_id: None,
                subject: text("target").map(|t| if t.starts_with('v') { format!("对话 {t}") } else { format!("需求 {t}") }).unwrap_or_default(),
                provider: text("engine").unwrap_or_else(|| "claude".into()),
                models: serde_json::from_value(d["models"].clone()).unwrap_or_default(),
                model: text("used_model").or_else(|| text("model").filter(|m| !m.is_empty())),
                cost_usd: d["cost_usd"].as_f64(),
                input_tokens: number("input_tokens"),
                output_tokens: number("output_tokens"),
                cache_read_tokens: number("cache_read_tokens"),
                cache_creation_tokens: number("cache_creation_tokens"),
                premium_requests: d["premium_requests"].as_f64(),
                duration_ms: number("duration_ms"),
                ttft_ms: number("ttft_ms"),
                is_error: failed || d["is_error"].as_bool().unwrap_or(false),
                subtype: text("subtype").or_else(|| text("error")).unwrap_or_default(),
            }
        })
        .collect();
    out.sort_by(|a, b| b.ts.cmp(&a.ts).then(b.event_id.cmp(&a.event_id)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crewforge_store::app::{Event, Project};
    use serde_json::{Value, json};

    const DAY: i64 = 86_400_000;
    const NOW: i64 = 1_800_000_000_000;

    fn event(kind: &str, at: i64, data: Value) -> Event {
        serde_json::from_value(json!({"at": at, "kind": kind, "project_id": "p", "data": data})).unwrap()
    }

    /// 开发：一次用了两个模型，一次执行失败；测试（Copilot）：只有模型名与高级请求；十天前还有一次。
    fn records(since: Option<i64>, until: Option<i64>) -> Vec<CallRec> {
        let events = [
            event("run_finished", NOW - 3_600_000, json!({"role": "developer", "purpose": "implement", "target": "001-1", "engine": "claude", "cost_usd": 0.30, "input_tokens": 3, "output_tokens": 16,
                "cache_read_tokens": 100, "cache_creation_tokens": 50, "duration_ms": 2000, "ttft_ms": 800,
                "models": [{"model":"sonnet","input":2,"output":14,"cache_read":100,"cache_creation":50,"cost_usd":0.25},{"model":"haiku","input":1,"output":2,"cache_read":0,"cache_creation":0,"cost_usd":0.05}]})),
            event("run_failed", NOW - 1_800_000, json!({"role": "developer", "purpose": "vibe", "target": "v1", "engine": "claude", "duration_ms": 9000, "error": "中途退出"})),
            event("run_finished", NOW - 600_000, json!({"role": "tester", "purpose": "test", "target": "001-1", "engine": "copilot", "duration_ms": 3000, "used_model": "grok-4.7", "premium_requests": 1.0})),
            event("run_finished", NOW - 10 * DAY, json!({"role": "developer", "purpose": "implement", "engine": "claude", "cost_usd": 1.0, "duration_ms": 1000})),
            event("run_started", NOW, json!({})),
        ];
        let projects = [Project { id: "p".into(), company_id: "c".into(), name: "商店".into(), description: String::new(), scope: String::new(), path: "/shop".into(), importing: false }];
        records_from_files(&events, &projects, since, until)
    }

    fn overview(filter: &UsageFilter) -> UsageOverview {
        overview_of(records(filter.since, filter.until), records(None, None), filter, 0, NOW)
    }

    #[test]
    fn overview_summary_series_and_filter_menus() {
        let day = UsageFilter { since: Some(NOW - DAY), ..Default::default() };
        let o = overview(&day);
        assert_eq!((o.summary.turns, o.granularity.as_str()), (3, "hour"));
        assert!(o.series.len() >= 24 && o.series.iter().map(|p| p.totals.turns).sum::<u64>() == 3, "空的小时也有点，轴是连续的");
        assert_eq!((o.summary.errors, o.summary.premium_requests), (1, 1.0));
        assert_eq!((o.latency.p50_ms, o.latency.p95_ms), (Some(3000), Some(9000)));
        let month = overview(&UsageFilter { since: Some(NOW - 30 * DAY), ..Default::default() });
        assert_eq!((month.granularity.as_str(), month.summary.turns), ("day", 4));
        assert_eq!(o.heatmap.iter().map(|p| p.totals.turns).sum::<u64>(), 4, "热力图不受时间范围影响");
        // 筛选菜单自己的选项不受自己那一项筛选影响
        let copilot = overview(&UsageFilter { provider: Some("copilot".into()), ..day.clone() });
        assert_eq!((copilot.summary.turns, copilot.providers.len()), (1, 2));
        let developer = overview(&UsageFilter { employee_id: Some("developer".into()), ..day });
        assert_eq!((developer.summary.turns, developer.employees.len()), (2, 2));
    }

    #[test]
    fn stats_split_models_and_filters_apply() {
        let f = UsageFilter { since: Some(NOW - DAY), ..Default::default() };
        let stats = |dim: &str| stats_of(records(f.since, None), &f, dim);
        let models = stats("model").unwrap();
        let sonnet = models.iter().find(|g| g.key == "sonnet").unwrap();
        assert_eq!((sonnet.totals.output_tokens, sonnet.totals.cache_read_tokens), (14, 100));
        assert!((sonnet.totals.cost_usd - 0.25).abs() < 1e-9);
        assert!(["haiku", "grok-4.7", "unknown"].iter().all(|k| models.iter().any(|g| g.key == *k)));
        assert_eq!(stats("project").unwrap()[0].label, "商店");
        assert_eq!(stats("employee").unwrap().len(), 2);
        assert_eq!(stats("purpose").unwrap().len(), 3);
        assert!(stats("bogus").is_err());
        let haiku = calls_of(records(None, None), &UsageFilter { model: Some("haiku".into()), ..f }, 0, 50);
        assert_eq!(haiku.total, 1);
    }

    /// 旧记录里续接的费用是会话累计值；会话的第一次执行在时间范围之外时也要减掉。
    #[test]
    fn resumed_sessions_are_not_counted_twice() {
        let run = |at: i64, cost: f64, output: u64, total: u64| {
            event("run_finished", at, json!({"role": "developer", "engine": "claude", "session_id": "s", "cost_usd": cost, "output_tokens": output,
                "models": [{"model": "sonnet", "input": 0, "output": total, "cache_read": 0, "cache_creation": 0, "cost_usd": cost}]}))
        };
        let events = [run(NOW - 3 * DAY, 1.0, 10, 10), run(NOW - 1000, 1.5, 5, 15)];
        let cost = |since| {
            let records = records_from_files(&events, &[], since, None);
            let model = stats_of(records.clone(), &UsageFilter::default(), "model").unwrap()[0].totals.clone();
            (records.iter().filter_map(|r| r.cost_usd).sum::<f64>(), model.cost_usd, model.output_tokens)
        };
        assert_eq!(cost(None), (1.5, 1.5, 15));
        assert_eq!(cost(Some(NOW - DAY)), (0.5, 0.5, 5));
    }

    #[test]
    fn calls_are_paged_newest_first_with_readable_subjects() {
        let all = UsageFilter::default();
        let first = calls_of(records(None, None), &all, 0, 3);
        assert_eq!((first.total, first.rows.len()), (4, 3));
        assert!(first.rows[0].ts > first.rows[1].ts);
        assert_eq!(first.rows.iter().map(|r| r.subject.as_str()).collect::<Vec<_>>(), ["需求 001-1", "对话 v1", "需求 001-1"]);
        assert_eq!((first.rows[1].purpose_label.as_str(), first.rows[1].subtype.as_str()), ("对话", "中途退出"));
        assert_eq!(calls_of(records(None, None), &all, 1, 3).rows.len(), 1);
        let errors = calls_of(records(None, None), &UsageFilter { status: Some("error".into()), ..all.clone() }, 0, 10);
        assert_eq!(errors.total, 1);
        assert_eq!(calls_of(records(Some(NOW - 2 * DAY), Some(NOW - 1_000_000)), &all, 0, 10).total, 2);
    }
}

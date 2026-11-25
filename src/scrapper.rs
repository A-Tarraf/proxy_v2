use crate::exporter::Exporter;
use crate::proxy_common::{self, is_url_live, unix_ts};
use crate::proxy_common::{unix_ts_us, ProxyErr};
use crate::proxywireprotocol::{CounterSnapshot, CounterType, JobDesc, JobProfile};
use crate::trace::{Trace, TraceView};
use crate::ExporterFactory;
use crate::ftio::FtioClient;
use core::fmt;
use reqwest::blocking::Client;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fmt::write;
use std::sync::Arc;
use std::vec;

/// A child proxy that fails to answer is kept (and retried every
/// PROXY_RETRY_MS) until it has been failing for PROXY_EVICT_MS. A child
/// stalled by its file system for tens of seconds used to be evicted on
/// the first timeout and never came back. Its cumulative counters are
/// kept, so the next successful scrape delivers what it missed.
pub(crate) const PROXY_EVICT_MS: u64 = 60_000;
const PROXY_RETRY_MS: u64 = 5_000;
/// Scrape timeout for a child proxy; the scraping loop (which also samples
/// the local traces) waits this long on a child that does not answer
const PROXY_TIMEOUT_MS: u64 = 2_000;

use crate::systemmetrics::SystemMetrics;

enum ScraperType {
    Proxy,
    Prometheus,
    SystemMetrics {
        sys: Box<SystemMetrics>,
        /// Local per-job rank count last added to each job's job_mpi_ranks
        emitted_ranks: HashMap<String, f64>,
    },
    Trace {
        exporter: Arc<Exporter>,
        trace: Arc<Trace>,
    },
    Ftio {
        traces: Arc<TraceView>,
        jobid: String,
        ftio_client: Arc<FtioClient>,
    },
}

impl fmt::Display for ScraperType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ScraperType::Proxy => write!(f, "Proxy"),
            ScraperType::Prometheus => write!(f, "Prometheus"),
            ScraperType::SystemMetrics { .. } => write!(f, "System"),
            ScraperType::Trace { exporter: _, trace } => {
                write!(f, "Trace job {} in {}", trace.desc().jobid, trace.path())
            }
            ScraperType::Ftio { .. } => write!(f, "FTIO"),
        }
    }
}
pub struct ProxyScraper {
    target_url: String,
    state: HashMap<String, JobProfile>,
    factory: Option<Arc<ExporterFactory>>,
    period: u64,
    last_scrape: u64,
    /// Time of the first failure of the current run of failed scrapes
    failing_since: Option<u64>,
    /// Child that joins again after an eviction: the old parent kept what
    /// it counted so far, so its first scrape only sets the baseline
    baseline_first: bool,
    ttype: ScraperType,
}

#[derive(Serialize)]
pub struct ProxyScraperSnapshot {
    target_url: String,
    ttype: String,
    period: u64,
    last_scrape: u64,
}

impl ProxyScraperSnapshot {
    pub fn target_url(&self) -> &str { &self.target_url }
    pub fn ttype(&self) -> &str { &self.ttype }
}

impl ProxyScraper {
    fn detect_type(target_url: &String) -> Result<(String, ScraperType), ProxyErr> {
        if target_url == "/system" {
            return Ok((
                target_url.to_string(),
                ScraperType::SystemMetrics {
                    sys: Box::new(SystemMetrics::new()),
                    emitted_ranks: HashMap::new(),
                },
            ));
        }

        let url: String = if !target_url.starts_with("http") {
            "http://".to_string() + target_url.as_str()
        } else {
            target_url.to_string()
        };

        /* Now determine the type first as a Proxy Exporter */
        let test_page_url = url.clone() + "/is_admire_proxy.html";
        if is_url_live(&test_page_url, true).is_ok() {
            log::info!("{} is a Proxy Exporter", url);
            let joburl = url.clone() + "/job";
            return Ok((joburl, ScraperType::Proxy));
        }

        /* First as a prometheus exporter */
        let promurl = url.to_string() + "/metrics";
        if is_url_live(&promurl, false).is_ok() {
            log::info!("{} is a Prometheus Exporter", url);
            return Ok((promurl, ScraperType::Prometheus));
        }

        Err(ProxyErr::new(
            format!("Failed to determine type of {}", target_url).as_str(),
        ))
    }

    pub(crate) fn new(
        target_url: &String,
        period: u64,
        factory: Arc<ExporterFactory>,
    ) -> Result<ProxyScraper, ProxyErr> {
        let (url, ttype) = ProxyScraper::detect_type(target_url)?;
        log::info!("Creating a scrapper to {} for a period of {}", url, period);
        Ok(ProxyScraper {
            target_url: url,
            state: HashMap::new(),
            factory: Some(factory),
            period,
            last_scrape: 0,
            failing_since: None,
            baseline_first: false,
            ttype,
        })
    }

    pub(crate) fn newtrace(
        exporter: Arc<Exporter>,
        trace: Arc<Trace>,
    ) -> Result<ProxyScraper, ProxyErr> {
        Ok(ProxyScraper {
            target_url: format!("/trace.{}", trace.desc().jobid),
            state: HashMap::new(),
            factory: None,
            period: proxy_common::get_proxy_period(),
            last_scrape: 0,
            failing_since: None,
            baseline_first: false,
            ttype: ScraperType::Trace { exporter, trace },
        })
    }

    pub(crate) fn newftio(
        traces: Arc<TraceView>,
        jobid: &String,
        ftio_client: Arc<FtioClient>,
    ) -> Result<ProxyScraper, ProxyErr> {
        Ok(ProxyScraper {
            target_url: format!("/FTIO/{}", jobid),
            state: HashMap::new(),
            factory: None,
            period: 10000,
            last_scrape: 0,
            failing_since: None,
            baseline_first: false,
            ttype: ScraperType::Ftio {
                traces,
                jobid: jobid.to_string(),
                ftio_client,
            },
        })
    }

    #[allow(unused)]
    pub(crate) fn snapshot(&self) -> ProxyScraperSnapshot {
        ProxyScraperSnapshot {
            target_url: self.target_url.to_string(),
            ttype: self.ttype.to_string(),
            period: self.period,
            last_scrape: self.last_scrape / 1000,
        }
    }

    pub(crate) fn url(&self) -> &String {
        &self.target_url
    }

    pub(crate) fn get_url_if_proxy(&self) -> Option<&String> {
        match &self.ttype {
            ScraperType::Proxy => Some(&self.target_url),
            _ => None,
        }
    }

    pub(crate) fn set_baseline_first(&mut self) {
        self.baseline_first = true;
    }

    /// True once a failing child proxy has been failing for PROXY_EVICT_MS
    pub(crate) fn evictable(&self) -> bool {
        match self.failing_since {
            Some(since) => unix_ts() - since >= PROXY_EVICT_MS,
            None => true,
        }
    }

    pub(crate) fn relax_tracked_jobs(&self) {
        if let Some(factory) = &self.factory {
            for desc in self.state.values().map(|p| p.desc.clone()).collect::<Vec<_>>() {
                if let Err(e) = factory.relax_job(&desc) {
                    log::debug!("relax_job {} on scraper teardown: {}", desc.jobid, e);
                }
            }
        }
    }

    fn scrape_proxy(&mut self) -> Result<(), Box<dyn Error>> {
        let mut deleted: Vec<JobDesc> = Vec::new();

        /* Bounded timeout: a hung peer must not stall the whole scraping loop */
        let client = Client::builder()
            .timeout(std::time::Duration::from_millis(PROXY_TIMEOUT_MS))
            .build()?;
        let response = client.get(&self.target_url).send()?;

        // Check if the response was successful (status code 200 OK)
        if response.status().is_success() {
            // Deserialize the JSON response into your data structure
            let mut profiles: Vec<JobProfile> = response.json()?;
            let new_keys: HashSet<String> = profiles.iter().map(|v| v.desc.jobid.clone()).collect();

            /* First detect if a job has left */
            for (k, v) in self.state.iter() {
                if !new_keys.contains(k) {
                    /* Key has been dropped save name in list for notify */
                    deleted.push(v.desc.clone());
                    if let Some(factory) = &self.factory {
                        /* job_mpi_ranks is a current count, not a running
                         * total: the job is gone from the child's whole
                         * subtree, so take back what it last added here */
                        if let (Some(c), Some(e)) =
                            (v.get("job_mpi_ranks"), factory.resolve_by_id(k))
                        {
                            let mut gone = CounterSnapshot {
                                ctype: c.ctype.zeroed(),
                                ..c.clone()
                            };
                            gone.delta(&c)?;
                            e.accumulate(&gone, true)?;
                        }
                        factory.relax_job(&v.desc)?;
                    } else {
                        unreachable!("Proxy scrapes should have a factory");
                    }
                }
            }

            /* Remove all deleted from the shadow state */
            for k in deleted.iter() {
                self.state.remove(&k.jobid);
            }

            /* Now Update Values */
            let factory = if let Some(factory) = &self.factory {
                factory
            } else {
                unreachable!("Proxy scrapes should have a factory");
            };

            for p in profiles.iter_mut() {
                log::trace!("Scraping {} from {}", p.desc.jobid, self.target_url);
                let cur: JobProfile;
                if let Some(previous) = self.state.get_mut(&p.desc.jobid) {
                    /* We clone previous snapshot before substracting */
                    cur = p.clone();
                    p.substract(previous)?;
                } else {
                    /* New Job Register in Job List */
                    let _ = factory.resolve_job(&p.desc, false);
                    cur = p.to_owned();
                    if self.baseline_first {
                        self.state.insert(p.desc.jobid.to_string(), cur);
                        continue;
                    }
                }

                if let Some(exporter) = factory.resolve_by_id(&p.desc.jobid) {
                    for cnt in p.counters.iter() {
                        /* Declare with a ZERO value: push() initializes a new
                         * entry with the snapshot as-is, and the accumulate
                         * below adds the value — pushing the raw snapshot
                         * counted the first import twice (each aggregation
                         * hop then showed child_now + child_first_seen) */
                        let decl = CounterSnapshot {
                            ctype: cnt.ctype.zeroed(),
                            ..cnt.clone()
                        };
                        exporter.push(&decl)?;
                        exporter.accumulate(cnt, true)?;
                    }
                } else {
                    return Err(ProxyErr::newboxed("No such JobID"));
                }

                /* Now insert the non-substracted for next call state */
                self.state.insert(p.desc.jobid.to_string(), cur);
            }
            self.baseline_first = false;
        } else {
            return Err(ProxyErr::newboxed("Failed to make scraping request"));
        }

        Ok(())
    }

    fn prometheus_sample_name(s: &prometheus_parse::Sample) -> String {
        let mut name = s.metric.to_string();

        if !s.labels.is_empty() {
            name = format!("{}{{{}\"}}", name, s.labels);
        }

        name
    }

    fn scrape_prometheus(&mut self) -> Result<(), Box<dyn Error>> {
        let client = Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()?;
        let response = client.get(&self.target_url).send()?;
        let data = response.text()?;

        let lines: Vec<_> = data.lines().map(|s| Ok(s.to_string())).collect();
        let metrics = prometheus_parse::Scrape::parse(lines.into_iter())?;

        let factory = if let Some(factory) = &self.factory {
            factory
        } else {
            unreachable!("Proxy scrapes should have a factory");
        };

        // We push in MAIN, NODE and All exporters which may generate profiles
        // THese exporters are the one attached locally and thus bound to
        // node local performance
        let mut target_exporters: Vec<Arc<Exporter>> = vec![factory.get_main(), factory.get_node()];

        if let Ok(mut locals) = factory.get_local_job_exporters() {
            target_exporters.append(&mut locals);

            for v in metrics.samples {
                let doc: String = metrics
                    .docs
                    .get(&v.metric)
                    .unwrap_or(&"".to_string())
                    .clone();

                let entry: Option<CounterSnapshot> = match v.value {
                    prometheus_parse::Value::Counter(value) => Some(CounterSnapshot {
                        name: ProxyScraper::prometheus_sample_name(&v),
                        ctype: CounterType::Counter {
                            ts: proxy_common::unix_ts_us(),
                            value,
                        },
                        doc,
                    }),
                    prometheus_parse::Value::Gauge(value) => Some(CounterSnapshot {
                        name: ProxyScraper::prometheus_sample_name(&v),
                        ctype: CounterType::Gauge {
                            min: 0.0,
                            max: 0.0,
                            hits: 1.0,
                            total: value,
                        },
                        doc,
                    }),
                    _ => None,
                };

                for e in target_exporters.iter() {
                    if let Some(m) = entry.clone() {
                        e.push(&m)?;
                        e.accumulate(&m, false)?;
                    }
                }
            }
        }

        Ok(())
    }

    fn scrape_system_metrics(&mut self) -> Result<(), Box<dyn Error>> {
        let (sys, emitted_ranks) = match &mut self.ttype {
            ScraperType::SystemMetrics { sys, emitted_ranks } => (sys, emitted_ranks),
            _ => {
                unreachable!();
            }
        };

        let factory = if let Some(factory) = &self.factory {
            factory
        } else {
            unreachable!("Proxy scrapes should have a factory");
        };

        let mut metrics = sys.scrape()?;

        // Push the number of locally connected exporter processes so it appears in time-series traces
        let conn_count = factory.connected_procs.load(std::sync::atomic::Ordering::Relaxed) as f64;
        metrics.push(CounterSnapshot::new(
            "proxy_connected_procs".to_string(),
            &[],
            "Number of exporter processes (MPI wrapper, strace, ...) currently connected to this proxy node".to_string(),
            CounterType::Gauge { min: conn_count, max: conn_count, hits: 1.0, total: conn_count },
        ));

        // Actual MPI ranks on this node: one MPI-exporter connection per rank
        let rank_count = factory.mpi_ranks.load(std::sync::atomic::Ordering::Relaxed) as f64;
        metrics.push(CounterSnapshot::new(
            "proxy_mpi_ranks".to_string(),
            &[],
            "Number of MPI ranks currently running on this proxy node".to_string(),
            CounterType::Gauge { min: rank_count, max: rank_count, hits: 1.0, total: rank_count },
        ));

        // We push in MAIN, NODE and All exporters which may generate profiles
        // THese exporters are the one attached locally and thus bound to
        // node local performance
        let mut target_exporters: Vec<Arc<Exporter>> = vec![factory.get_main(), factory.get_node()];

        if let Ok(locals) = factory.get_local_job_exporters_with_ids() {
            let job_ranks = factory.job_mpi_ranks.lock().unwrap().clone();

            /* Forget jobs whose local exporter is gone: a later exporter
             * for the same id starts from zero again */
            emitted_ranks.retain(|jobid, _| locals.iter().any(|(id, _)| id == jobid));

            for (jobid, e) in locals.iter() {
                /* Per-job rank count as a Counter, SUMMED across nodes when an
                 * aggregating proxy merges the job profiles — so a malleable
                 * job growing or shrinking its ranks at runtime shows the
                 * change in its own trace. Add only the change of the local
                 * count: a proxy with both local ranks and child proxies
                 * running the job also merges the children's counts into this
                 * counter, and setting it would overwrite them. */
                let n = *job_ranks.get(jobid).unwrap_or(&0) as f64;
                let last = emitted_ranks.insert(jobid.clone(), n).unwrap_or(0.0);
                let m = CounterSnapshot::new(
                    "job_mpi_ranks".to_string(),
                    &[],
                    "Current number of MPI ranks of this job (per node; summed across nodes on aggregating proxies)".to_string(),
                    CounterType::Counter { ts: unix_ts_us(), value: n - last },
                );
                /* Declare with a ZERO value, then add the delta */
                e.push(&CounterSnapshot {
                    ctype: m.ctype.zeroed(),
                    ..m.clone()
                })?;
                e.accumulate(&m, true)?;
                target_exporters.push(e.clone());
            }

            /* MAIN and NODE get every node metric. Job traces get only the
             * unlabelled totals (CPU total, load, memory, ranks): the
             * per-core, per-sensor, per-disk and per-NIC series are ~90 % of
             * a job trace sample, say nothing about the job, and are summed
             * across nodes when aggregated */
            for (i, e) in target_exporters.iter().enumerate() {
                for m in metrics.iter() {
                    if i >= 2 && m.name.contains('{') {
                        continue;
                    }
                    e.push(m)?;
                    e.accumulate(m, false)?;
                }
            }
        }

        Ok(())
    }

    fn scrape_trace(
        &mut self,
        exporter: Arc<Exporter>,
        trace: Arc<Trace>,
    ) -> Result<(), Box<dyn Error>> {
        let data = exporter.profile(trace.desc(), false)?;
        if let Some(new_sampling) = trace.push(data, self.period)? {
            log::info!(
                "Lowering sampling period for {} to {} ms",
                trace.path(),
                new_sampling
            );
            self.period = new_sampling;
        }

        Ok(())
    }

    /// FTIO analysis (trace export + ZMQ round-trip + model fit) can take
    /// seconds per job and its ZMQ timeouts are tens of seconds. Running it
    /// inline would block the scraping loop and starve every trace scraper
    /// (jobs would get one data point instead of one per second). So it is
    /// dispatched to a background thread. The `in_flight` guard lives on the
    /// shared FtioClient: at most ONE analysis at a time per proxy process,
    /// across all jobs, so the FTIO server is never flooded.
    fn scrape_ftio(&self, traces: Arc<TraceView>, jobid: String, ftio_client: Arc<FtioClient>) {
        use std::sync::atomic::Ordering;
        if ftio_client.in_flight.swap(true, Ordering::SeqCst) {
            /* Another FTIO analysis of this proxy is still running — skip */
            return;
        }
        std::thread::spawn(move || {
            if let Err(e) = traces.generate_ftio_model(&jobid, ftio_client.clone()) {
                log::warn!("FTIO scrape failed (FTIO unavailable?): {}", e);
            }
            ftio_client.in_flight.store(false, Ordering::SeqCst);
        });
    }

    pub(crate) fn scrape(&mut self) -> Result<(), Box<dyn Error>> {
        if unix_ts().saturating_sub(self.last_scrape) < self.period {
            /* Not to be scraped yet */
            return Ok(());
        }

        log::debug!("Scraping {}", self.target_url);

        match &self.ttype {
            ScraperType::Proxy => {
                if let Err(e) = self.scrape_proxy() {
                    let now = unix_ts();
                    self.failing_since.get_or_insert(now);
                    /* Retry later instead of at every loop iteration */
                    self.last_scrape = now + PROXY_RETRY_MS.saturating_sub(self.period);
                    return Err(e);
                }
                if let Some(since) = self.failing_since.take() {
                    log::warn!(
                        "Proxy {} answers again after {} ms",
                        self.target_url,
                        unix_ts() - since
                    );
                }
            }
            ScraperType::Prometheus => {
                self.scrape_prometheus()?;
            }
            ScraperType::SystemMetrics { .. } => {
                self.scrape_system_metrics()?;
            }
            ScraperType::Trace { exporter, trace } => {
                self.scrape_trace(exporter.clone(), trace.clone())?;
            }
            ScraperType::Ftio { traces, jobid, ftio_client } => {
                self.scrape_ftio(traces.clone(), jobid.clone(), ftio_client.clone());
            }
        }

        self.last_scrape = unix_ts();

        Ok(())
    }
}

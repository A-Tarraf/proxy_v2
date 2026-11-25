use crate::proxy_common::{self, gen_range, ProxyErr};
use crate::proxywireprotocol::{self, ApiResponse, CounterSnapshot, CounterType, JobProfile};
use crate::{
    exporter::{Exporter, ExporterFactory},
    proxy_common::{concat_slices, derivate_time_serie, hostname, parse_bool},
};

use colored::Colorize;
use rouille::input::json::JsonError;
use rouille::{Request, Response};
use serde::Deserialize;
use static_files::Resource;
use std::collections::HashMap;
use std::hash::Hash;
use std::path::Path;

use std::sync::{Arc, Mutex, RwLock};

use crate::squeue;
use reqwest::blocking::Client as HttpClient;

include!(concat!(env!("OUT_DIR"), "/generated.rs"));

/*************
 * WEBSERVER *
 *************/

/// Fallback scrape period when a node cannot be asked for its own.
const DEFAULT_PERIOD_MS: u64 = 1000;

struct ClientPivot {
    url: String,
    refcount: u32,
    child: Vec<String>,
    depth: i32,
}

impl ClientPivot {
    fn new(url: String) -> ClientPivot {
        ClientPivot {
            url,
            refcount: 0,
            child: Vec::new(),
            depth: 0,
        }
    }

    fn mapto(&mut self, child_url: String) {
        self.refcount += 1;
        self.child.push(child_url);
    }

    fn removefrom(&mut self, child_url: &String) {
        self.refcount -= 1;
        self.child.retain(|x| x != child_url);
    }

    #[allow(unused)]
    fn is_partial(&self, max_branches: u64) -> bool {
        if (self.refcount < max_branches as u32) && (0 < self.refcount) {
            return true;
        }
        false
    }

    #[allow(unused)]
    fn is_free(&self, max_branches: u64) -> bool {
        if self.refcount < max_branches as u32 {
            return true;
        }

        false
    }

    fn set_depth(&mut self, depth: i32) {
        self.depth = depth;
    }

    fn get_depth_if_not_full(&self, max_branches: u64) -> i32 {
        if self.refcount < max_branches as u32 {
            return self.depth;
        } else {
            return i32::MAX;
        }
    }
}

pub(crate) struct Web {
    port: u32,
    factory: Arc<ExporterFactory>,
    static_files: HashMap<String, Resource>,
    known_client: Mutex<Vec<ClientPivot>>,
}

enum WebResponse {
    #[allow(unused)]
    Html(String),
    StaticHtml(String, &'static str, Vec<u8>),
    Text(String),
    BadReq(String),
    Success(String),
    #[allow(unused)]
    Redirect302(String),
    Native(Response),
    NoSuchDoc(),
}

impl WebResponse {
    fn serialize(self: WebResponse) -> Response {
        match self {
            WebResponse::Html(s) => Response::html(s),
            WebResponse::StaticHtml(name, mime, data) => {
                log::trace!("{} {} as {}", "STATIC".yellow(), name, mime);
                Response::from_data(mime, data)
            }
            WebResponse::Text(s) => Response::text(s),
            WebResponse::BadReq(operation) => {
                let r = ApiResponse {
                    operation,
                    success: false,
                };
                Response::json(&r).with_status_code(400)
            }
            WebResponse::Success(operation) => {
                let r = ApiResponse {
                    operation,
                    success: true,
                };
                Response::json(&r)
            }
            WebResponse::NoSuchDoc() => Response::empty_404(),
            WebResponse::Redirect302(url) => Response::redirect_302(url),
            WebResponse::Native(response) => response,
        }
    }
}

impl Web {
    pub(crate) fn new(port: u32, factory: Arc<ExporterFactory>) -> Web {
        let web = Web {
            port,
            factory,
            static_files: generate()
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            known_client: Mutex::new(Vec::new()),
        };
        /* Add myself in the URLs */
        web.known_client
            .lock()
            .unwrap()
            .push(ClientPivot::new(web.url()));
        web
    }

    pub(crate) fn url(&self) -> String {
        format!("{}:{}", hostname(), self.port)
    }

    fn default_doc() -> String {
        "".to_string()
    }

    fn parse_key_value(req: &Request) -> (Option<String>, Option<f64>, String, Option<String>) {
        let key: Option<String>;
        let svalue: Option<String>;
        let parsed_value: Option<f64>;
        let error: Option<String>;
        let doc: String; // Optionnal
        #[derive(Deserialize)]
        struct KeyValue {
            key: String,
            value: String,
            #[serde(default = "Web::default_doc")]
            doc: String,
        }

        match req.method() {
            "GET" => {
                key = req.get_param("key");
                svalue = req.get_param("value");
                match req.get_param("doc") {
                    Some(e) => {
                        doc = e;
                    }
                    None => {
                        doc = Web::default_doc();
                    }
                }
                error = None;
            }
            "POST" => {
                let kv: Result<KeyValue, rouille::input::json::JsonError> =
                    rouille::input::json_input(req);
                match kv {
                    Ok(v) => {
                        key = Some(v.key);
                        svalue = Some(v.value);
                        doc = v.doc;
                        error = None;
                    }
                    Err(e) => {
                        key = None;
                        svalue = None;
                        doc = Web::default_doc();
                        error = Some(e.to_string());
                    }
                }
            }
            _ => {
                key = None;
                svalue = None;
                doc = Web::default_doc();
                error = Some(format!("No such request type {}", req.method()));
            }
        }

        if let Some(val) = svalue {
            match val.parse::<f64>() {
                Ok(val) => {
                    parsed_value = Some(val);
                }
                Err(e) => {
                    return (key, None, doc, Some(e.to_string()));
                }
            }
        } else {
            parsed_value = None;
        }

        (key, parsed_value, doc, error)
    }

    fn handle_set(&self, req: &Request) -> WebResponse {
        let key: Option<String>;
        let error: Option<String>;
        let value: Option<f64>;
        let _doc: String;

        (key, value, _doc, error) = Web::parse_key_value(req);

        if error.is_some() {
            return WebResponse::BadReq(format!("Error parsing parameters: {}", error.unwrap()));
        }

        let key = key.unwrap();
        let value = value.unwrap();

        let snap = CounterSnapshot {
            name: key,
            doc: "".to_string(),
            ctype: CounterType::Counter {
                ts: proxy_common::unix_ts_us() as u64,
                value,
            },
        };

        match self.factory.get_main().set(snap) {
            Ok(_) => WebResponse::Success("set".to_string()),
            Err(e) => WebResponse::BadReq(e.to_string()),
        }
    }

    fn handle_accumulate(&self, req: &Request) -> WebResponse {
        let key: Option<String>;
        let error: Option<String>;
        let value: Option<f64>;
        let _doc: String;

        (key, value, _doc, error) = Web::parse_key_value(req);

        if error.is_some() {
            return WebResponse::BadReq(format!("Error parsing parameters: {}", error.unwrap()));
        }

        let key = key.unwrap();
        let value = value.unwrap();

        let snap = CounterSnapshot {
            name: key,
            doc: "".to_string(),
            ctype: CounterType::Counter {
                ts: proxy_common::unix_ts_us() as u64,
                value,
            },
        };

        match self.factory.get_main().accumulate(&snap, false) {
            Ok(_) => WebResponse::Success("inc".to_string()),
            Err(e) => WebResponse::BadReq(e.to_string()),
        }
    }

    fn handle_push(&self, req: &Request) -> WebResponse {
        let key: Option<String>;
        let error: Option<String>;
        let doc: String;

        (key, _, doc, error) = Web::parse_key_value(req);

        if error.is_some() {
            return WebResponse::BadReq(format!("Error parsing parameters: {}", error.unwrap()));
        }

        let key = key.unwrap();

        let snap = CounterSnapshot {
            name: key,
            doc,
            ctype: CounterType::newcounter(),
        };

        match self.factory.get_main().push(&snap) {
            Ok(_) => WebResponse::Success("push".to_string()),
            Err(e) => WebResponse::BadReq(e.to_string()),
        }
    }

    fn serialize_exporter(exporter: &Arc<Exporter>) -> WebResponse {
        match exporter.serialize() {
            Ok(v) => WebResponse::Text(v),
            Err(e) => WebResponse::BadReq(e.to_string()),
        }
    }

    fn handle_metrics(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("job") {
            if let Some(exporter) = self.factory.resolve_by_id(&jobid) {
                Web::serialize_exporter(&exporter)
            } else {
                WebResponse::BadReq(format!("No such jobid {}", jobid))
            }
        } else {
            let mut output = match self.factory.get_main().serialize() {
                Ok(v) => v,
                Err(e) => return WebResponse::BadReq(e.to_string()),
            };
            let count = self.factory.connected_procs.load(std::sync::atomic::Ordering::Relaxed);
            let ranks = self.factory.mpi_ranks.load(std::sync::atomic::Ordering::Relaxed);
            let procs_line = format!(
                "# HELP proxy_connected_procs Number of exporter processes currently connected to this proxy node\n\
                 # TYPE proxy_connected_procs gauge\n\
                 proxy_connected_procs {}\n\
                 # HELP proxy_mpi_ranks Number of MPI ranks currently running on this proxy node\n\
                 # TYPE proxy_mpi_ranks gauge\n\
                 proxy_mpi_ranks {}\n",
                count, ranks
            );
            output = output.replace("# EOF\n", &format!("{}\n# EOF\n", procs_line));
            WebResponse::Text(output)
        }
    }

    /// Sum a scalar prometheus metric (`<metric_name> <value>`) over this
    /// proxy and all registered compute proxies.
    fn sum_cluster_metric(&self, local: usize, metric_name: &str) -> usize {
        let mut total = local;
        let prefix = format!("{} ", metric_name);
        let client = HttpClient::builder()
            .timeout(std::time::Duration::from_millis(500))
            .build()
            .unwrap_or_default();
        for scrape in self.factory.list_scrapes() {
            if scrape.ttype() != "Proxy" {
                continue;
            }
            // Proxy scrapes store target_url as "<base>/job"; strip that suffix to get base URL
            let base = scrape.target_url().trim_end_matches("/job");
            let url = format!("{}/metrics", base);
            if let Ok(resp) = client.get(&url).send() {
                if let Ok(body) = resp.text() {
                    for line in body.lines() {
                        if line.starts_with('#') {
                            continue;
                        }
                        if let Some(val_str) = line.strip_prefix(&prefix) {
                            if let Ok(n) = val_str.trim().parse::<usize>() {
                                total += n;
                            }
                        }
                    }
                }
            }
        }
        total
    }

    fn handle_procs(&self, _req: &Request) -> WebResponse {
        let local = self.factory.connected_procs.load(std::sync::atomic::Ordering::Relaxed);
        let total = self.sum_cluster_metric(local, "proxy_connected_procs");
        WebResponse::Native(Response::json(&total))
    }

    fn handle_ranks(&self, _req: &Request) -> WebResponse {
        let local = self.factory.mpi_ranks.load(std::sync::atomic::Ordering::Relaxed);
        let total = self.sum_cluster_metric(local, "proxy_mpi_ranks");
        WebResponse::Native(Response::json(&total))
    }

    fn handle_queue(&self, _req: &Request) -> WebResponse {
        match squeue::SqueueJobList::init() {
            Ok(q) => WebResponse::Native(Response::json(&q)),
            Err(e) => WebResponse::BadReq(format!("Failed to call squeue: {}", e)),
        }
    }

    fn handle_queue_model(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("job") {
            match squeue::SqueueJobList::init() {
                Ok(jlist) => match jlist.job_cmd(&jobid) {
                    Some(pending) => {
                        if let Ok(jsonl) = self.factory.profile_store.get_jsonl_by_cmd(&pending) {
                            return WebResponse::Native(Response::text(jsonl));
                        } else {
                            return WebResponse::BadReq(format!(
                                "Failed to retrieve a model for : {} ({})",
                                jobid, pending
                            ));
                        }
                    }
                    None => {
                        WebResponse::BadReq(format!("Failed to retrieve a job with id : {}", jobid))
                    }
                },
                Err(e) => WebResponse::BadReq(format!("Failed to call squeue: {}", e)),
            }
        } else {
            WebResponse::BadReq(format!("A Job Parameter is required"))
        }
    }

    fn handle_tracelist(&self, _req: &Request) -> WebResponse {
        let traces = self.factory.trace_store.list();
        WebResponse::Native(Response::json(&traces))
    }

    fn handle_traceread(&self, req: &Request) -> WebResponse {
        let filter = req.get_param("filter");
        if let Some(jobid) = req.get_param("job") {
            match self.factory.trace_store.read(&jobid, filter) {
                Ok(data) => {
                    return WebResponse::Native(Response::json(&data));
                }
                Err(e) => {
                    return WebResponse::BadReq(format!("Failed to generate data {}", e));
                }
            }
        }
        WebResponse::BadReq("No job GET parameter passed".to_string())
    }

    fn handle_tracemetrics(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("job") {
            match self.factory.trace_store.metrics(&jobid) {
                Ok(data) => {
                    return WebResponse::Native(Response::json(&data));
                }
                Err(e) => {
                    return WebResponse::BadReq(format!("Failed to generate data {}", e));
                }
            }
        }
        WebResponse::BadReq("No job GET parameter passed".to_string())
    }

    fn handle_tracesize(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("jobid") {
            match self.factory.trace_store.get_trace_sizes(&jobid) {
                Some(size) => {
                    return WebResponse::Native(Response::json(&size));
                }
                None => {
                    return WebResponse::BadReq(format!("No such jobid {}", jobid));
                }
            }
        }
        WebResponse::BadReq("No job GET parameter passed".to_string())
    }

    fn handle_traceplot(&self, req: &Request) -> WebResponse {
        #[derive(Deserialize)]
        struct Plotdef {
            jobid: String,
            filter: String,
            derivate: bool,
        }

        let (jobid, filter, derivate) = match req.method() {
            "GET" => (
                req.get_param("jobid"),
                req.get_param("filter"),
                match req.get_param("derivate") {
                    Some(e) => parse_bool(e.as_str()),
                    None => false,
                },
            ),
            "POST" => {
                let sel: Result<Plotdef, JsonError> = rouille::input::json_input(req);
                match sel {
                    Ok(e) => (Some(e.jobid), Some(e.filter), e.derivate),
                    Err(_) => {
                        return WebResponse::BadReq(
                            "Failed to parse plot POST request".to_string(),
                        );
                    }
                }
            }
            _ => (None, None, false),
        };

        if filter.is_none() {
            return WebResponse::BadReq("No filter GET parameter passed".to_string());
        }

        if let Some(jobid) = jobid {
            match self.factory.trace_store.plot(&jobid, filter.unwrap()) {
                Ok(data) => {
                    /* Do we need to derivate ? */
                    let fdata = if derivate {
                        derivate_time_serie(&data)
                    } else {
                        data
                    };
                    return WebResponse::Native(Response::json(&fdata));
                }
                Err(e) => {
                    return WebResponse::BadReq(format!("Failed to generate data {}", e));
                }
            }
        }
        WebResponse::BadReq("No job GET parameter passed".to_string())
    }

    fn handle_join_list(&self, _req: &Request) -> WebResponse {
        let scrapes = self.factory.list_scrapes();
        WebResponse::Native(Response::json(&scrapes))
    }

    /// True if the given host:port is already attached to the proxy tree as
    /// seen from this node: scraped directly, or recorded by /pivot as the
    /// child of a DIFFERENT parent. A proxy with two parents gets its
    /// metrics summed twice at the root, so joins must be idempotent — but
    /// the follow-up join a freshly pivoted proxy sends to its assigned
    /// parent (possibly this very node) must still go through.
    fn already_in_tree(&self, hostport: &String) -> bool {
        if self.factory.has_scrape(hostport) {
            return true;
        }
        let me = self.url();
        let clients = self.known_client.lock().unwrap_or_else(|e| e.into_inner());
        clients
            .iter()
            .any(|c| c.url != me && c.child.iter().any(|ch| ch == hostport))
    }

    fn join_one(&self, to: &String, period: u64, rejoin: bool) -> Result<String, String> {
        if self.already_in_tree(to) {
            return Ok(format!(
                "{} is already part of the proxy tree, not adding it again",
                to
            ));
        }

        ExporterFactory::add_scrape(self.factory.clone(), to, period, rejoin)
            .map_err(|e| format!("Failed to add {} for scraping : {}", to, e))?;

        /* Record the manual join in the pivot bookkeeping so later
         * /pivot placements and duplicate /join calls see it */
        let mut clients = self.known_client.lock().unwrap_or_else(|e| e.into_inner());
        /* A proxy that /pivot placed under us already has an entry: a second
         * one never fills up, so every later placement would pick it */
        if !clients.iter().any(|c| &c.url == to) {
            let mut nc = ClientPivot::new(to.clone());
            nc.set_depth(1);
            clients.push(nc);
        }

        Ok(format!("Added {} for scraping", to))
    }

    fn handle_join(&self, req: &Request) -> WebResponse {
        let to = req.get_param("to");

        if to.is_none() {
            return WebResponse::BadReq("No to parameter passed".to_string());
        }

        let to = to.unwrap();

        if to.contains("http") {
            return WebResponse::BadReq(
                "To should not be an URL (with http://) but host:port".to_string(),
            );
        }

        let period: u64 = match req.get_param("period") {
            Some(e) => e.parse::<u64>().unwrap_or(1000),
            None => 1000,
        };

        let rejoin = req.get_param("rejoin").is_some();

        match self.join_one(&to, period, rejoin) {
            Ok(msg) => WebResponse::Success(msg),
            Err(e) => WebResponse::BadReq(e),
        }
    }

    fn handle_join_multiple(&self, req: &Request) -> WebResponse {
        let to = req.get_param("to");

        if to.is_none() {
            return WebResponse::BadReq("No to parameter passed".to_string());
        }

        let to = to.unwrap();

        if to.contains("http") {
            return WebResponse::BadReq(
                "To should not be an URL (with http://) but host:port".to_string(),
            );
        }

        // Split multiple targets by &
        let targets: Vec<&str> = to.split('&').collect();

        // Split periods by & if provided
        let periods: Vec<u64> = match req.get_param("period") {
            Some(p) => p
                .split('&')
                .map(|s| s.parse::<u64>().unwrap_or(1000))
                .collect(),
            None => vec![1000; targets.len()],
        };

        for (i, target) in targets.iter().enumerate() {
            let period = if i < periods.len() { periods[i] } else { 1000 };

            if let Err(e) = self.join_one(&target.to_string(), period, false) {
                return WebResponse::BadReq(e);
            }
        }

        WebResponse::Success(format!("Added the following nodes for scraping: {}", to))
    }

    // recursive function to add a node to the subtree for binomial topology
    fn add_node_to_subtree(
        &self,
        clients: &mut Vec<ClientPivot>,
        order: u32,
        client_url: String,
    ) -> Option<String> {
        if order == 0 {
            return Some(client_url);
        }

        let children: Vec<String> = {
            let client = clients.iter_mut().find(|c| c.url == client_url).unwrap();
            client.child.clone()
        };

        let mut subtrees: Vec<(String, u32)> = Vec::new();

        for child_url in &children {
            if let Some(child_client) = clients.iter().find(|c| &c.url == child_url) {
                let subtree_size = self.get_subtree_size(clients, child_client);
                subtrees.push((child_url.clone(), subtree_size as u32));
            }
        }

        let mut found = String::new();

        for i in 0..order {
            if !found.is_empty() {
                subtrees.retain(|(u, _)| u != &found);
            }
            found.clear();

            for (subtree_url, subtree_size) in &subtrees {
                if *subtree_size == 2u32.pow(i) {
                    found = subtree_url.clone();
                    break;
                }
            }

            if !found.is_empty() {
                continue;
            }

            for (subtree_url, subtree_size) in &subtrees {
                if *subtree_size < 2u32.pow(i) {
                    return self.add_node_to_subtree(clients, i, subtree_url.clone());
                }
            }
        }

        Some(client_url)
    }

    // recursive function to get size of the subtree
    fn get_subtree_size(&self, clients: &Vec<ClientPivot>, client: &ClientPivot) -> u64 {
        let mut size = 1;

        for child_url in &client.child {
            if let Some(child_client) = clients.iter().find(|c| &c.url == child_url) {
                size += self.get_subtree_size(clients, child_client);
            }
        }

        size
    }

    // Find the target node to connect to based on the topology
    fn get_target_node(
        &self,
        clients: &mut Vec<ClientPivot>,
        max_branches: u64,
    ) -> String {
        if max_branches == 0 {
            let (root_refcount, root_url) = {
                let root = clients.iter_mut().find(|v| v.url == self.url()).unwrap();

                (root.refcount, root.url.clone())
            };
            let target_url = self.add_node_to_subtree(clients, root_refcount, root_url.clone());
            return target_url.unwrap();
        } else {
            return clients
                .iter_mut()
                .min_by_key(|v| v.get_depth_if_not_full(max_branches)).unwrap().url.clone();
        }
    }

    fn handle_pivot(&self, req: &Request) -> WebResponse {
        let from = req.get_param("from");

        if from.is_none() {
            return WebResponse::BadReq("No from parameter passed".to_string());
        }

        let from: String = from.unwrap().clone();

        if from.contains("http") {
            return WebResponse::BadReq(
                "From should not be an URL (with http://) but host:port".to_string(),
            );
        }

        let max_branches = self.factory.branches;

        let mut clients = self.known_client.lock().unwrap_or_else(|e| e.into_inner());

        /* Idempotence: if this proxy already registered (e.g. it was joined
         * manually or it re-pivots after a reconnect), return its existing
         * parent instead of mapping it a second time — a node with two
         * parents is double counted at the root */
        if self.factory.has_scrape(&from) {
            return WebResponse::Success(self.url());
        }
        if let Some(parent) = clients.iter().find(|c| c.child.iter().any(|ch| ch == &from)) {
            return WebResponse::Success(parent.url.clone());
        }

        // Find the target parent node

        let target_url = self.get_target_node(&mut clients, max_branches);
        let target = clients.iter_mut().find(|v| v.url == target_url);

        /* let mut target = clients.iter_mut().find(|v| v.is_partial());

        if target.is_none() {
            target = clients.iter_mut().find(|v| v.is_free());
        } */

        let resp: WebResponse;
        let mut depth = -1;

        if let Some(target) = target {
            target.mapto(from.to_string());

            depth = target.depth + 1;

            resp = WebResponse::Success(target.url.to_string());
        } else {
            resp = WebResponse::BadReq("Did not match any server".to_string());
        }

        let mut new_client = ClientPivot::new(from);
        new_client.set_depth(depth);

        clients.push(new_client);

        resp
    }

    fn handle_topo(&self, _req: &Request) -> WebResponse {
        let mut resp: Vec<(String, String)> = Vec::new();

        for c in self.known_client.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            for t in &c.child {
                resp.push((c.url.clone(), t.clone()))
            }
        }

        if resp.is_empty() {
            resp.push((self.url().to_string(), self.url().to_string()));
        }

        WebResponse::Native(Response::json(&resp))
    }

    /// Core TBON repair logic: removes `target_url` from `from_url`'s children and
    /// finds a replacement node to stitch the tree back together.
    /// Returns (replacement_url, period) on success, or an error response.
    fn repair_tbon(&self, from_url: &str, target_url: &str) -> WebResponse {
        let mut clients = self.known_client.lock().unwrap_or_else(|e| e.into_inner());

        let from_pos = match clients.iter().position(|v| v.url == from_url) {
            Some(p) => p,
            None => return WebResponse::BadReq(format!("No such from client {}", from_url)),
        };

        clients[from_pos].removefrom(&target_url.to_string());

        let mut replacement_url = String::new();

        if let Some(target_pos) = clients.iter().position(|v| v.url == target_url) {
            if clients[target_pos].refcount != 0 {
                let replacement_pos = clients
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, v)| v.depth)
                    .map(|(i, _)| i);

                if let Some(replacement_pos) = replacement_pos {
                    replacement_url = clients[replacement_pos].url.clone();

                    if !clients[target_pos].child.contains(&replacement_url) {
                        if let Some(parent_pos) = clients
                            .iter()
                            .position(|v| v.child.contains(&replacement_url))
                        {
                            clients[parent_pos].removefrom(&replacement_url);
                            let req_url = format!(
                                "http://{}/disconnect?target={}",
                                clients[parent_pos].url, replacement_url
                            );
                            let _resp = ApiResponse::query(&req_url);
                        }
                    }

                    clients[from_pos].mapto(replacement_url.clone());
                    let depth = clients[from_pos].depth + 1;
                    clients[replacement_pos].set_depth(depth);

                    let mut children: Vec<String> = clients[target_pos].child.clone();
                    children.retain(|x| x != &replacement_url);

                    for child in children.iter().cloned() {
                        clients[replacement_pos].mapto(child);
                    }

                    let children_param = children.join("&");
                    let mut periods: Vec<String> = Vec::new();
                    for child in &children {
                        let period_url = format!("http://{}/period", child);
                        let resp = ApiResponse::query(&period_url);
                        periods.push(if let Ok(r) = resp { r.operation } else { "1000".to_string() });
                    }
                    let periods_param = periods.join("&");

                    let req_url = format!(
                        "http://{}/join/multiple?to={}&period={}",
                        replacement_url, children_param, periods_param
                    );
                    let _resp = ApiResponse::query(&req_url);
                }
            }
        }

        clients.retain(|x| x.url != target_url);

        if replacement_url.is_empty() {
            return WebResponse::Success("Unresponsive node removed!".to_string());
        }

        let period_url = format!("http://{}/period", replacement_url);
        let period = ApiResponse::query(&period_url)
            .map(|r| r.operation)
            .unwrap_or_else(|_| "1000".to_string());
        WebResponse::Success(replacement_url + "&" + &period)
    }

    fn handle_remove(&self, req: &Request) -> WebResponse {
        let from_url = req.get_param("from");
        if from_url.is_none() {
            return WebResponse::BadReq("No from parameter passed".to_string());
        }
        let from_url: String = from_url.unwrap();
        if from_url.contains("http") {
            return WebResponse::BadReq(
                "From should not be an URL (with http://) but host:port".to_string(),
            );
        }

        let target_url = req.get_param("target");
        if target_url.is_none() {
            return WebResponse::BadReq("No target parameter passed".to_string());
        }
        let target_url: String = target_url.unwrap();
        if target_url.contains("http") {
            return WebResponse::BadReq(
                "Target should not be an URL (with http://) but host:port".to_string(),
            );
        }

        self.repair_tbon(&from_url, &target_url)
    }

    /// Called by a node that is about to leave gracefully.
    /// The root finds the departing node's parent, triggers immediate TBON repair,
    /// and pushes the replacement directly to the parent — no scrape timeout needed.
    fn handle_leave(&self, req: &Request) -> WebResponse {
        let from = req.get_param("from");
        if from.is_none() {
            return WebResponse::BadReq("No from parameter passed".to_string());
        }
        let from: String = from.unwrap();

        let parent_url: Option<String> = {
            let clients = self.known_client.lock().unwrap_or_else(|e| e.into_inner());
            clients.iter().find(|c| c.child.contains(&from)).map(|c| c.url.clone())
        };

        let parent_url = match parent_url {
            Some(p) => p,
            None => {
                log::info!("Leave from {} — not in TBON or is root, ignoring", from);
                return WebResponse::Success(format!("Node {} not tracked in TBON", from));
            }
        };

        // Disconnect the leaving node from its parent's scrape list
        let disconnect_url = format!("http://{}/disconnect?target={}", parent_url, from);
        let _ = ApiResponse::query(&disconnect_url);

        // Repair the TBON: find a replacement and wire it in
        let repair_resp = self.repair_tbon(&parent_url, &from);

        // If repair found a replacement, tell the parent to start scraping it
        if let WebResponse::Success(ref payload) = repair_resp {
            let parts: Vec<&str> = payload.split('&').collect();
            if parts.len() == 2 && !parts[0].is_empty() {
                let replacement = parts[0];
                let period = parts[1];
                let join_url = format!(
                    "http://{}/join?to={}&period={}",
                    parent_url, replacement, period
                );
                let _ = ApiResponse::query(&join_url);
                log::info!(
                    "Graceful leave: {} departed, {} wired to parent {}",
                    from, replacement, parent_url
                );
            }
        }

        WebResponse::Success(format!("Node {} left gracefully", from))
    }

    // Remove the proxy from the scrape list
    fn handle_disconnect(&self, req: &Request) -> WebResponse {
        let target_url = req.get_param("target");
        if target_url.is_none() {
            return WebResponse::BadReq("No target parameter passed".to_string());
        }

        let mut target_url: String = target_url.unwrap().clone();

        if !target_url.contains("http") {
            target_url = format!("http://{}/job", target_url);
        }
        if let Err(e) = ExporterFactory::remove_scrape(self.factory.clone(), &target_url) {
            return WebResponse::BadReq(format!("Failed to remove {}: {}", target_url, e));
        }

        WebResponse::Success(format!("Removed {} from scraping", target_url))
    }

    // Get period of the Exporter Factory
    fn handle_period(&self, _req: &Request) -> WebResponse {
        println!("Handling period request");
        let period = self.factory.period.read().unwrap();
        println!("Period is {}", *period);
        WebResponse::Success(period.to_string())
    }

    fn handle_job(&self, req: &Request) -> WebResponse {
        self.factory
            .last_parent_scrape
            .store(proxy_common::unix_ts(), std::sync::atomic::Ordering::Relaxed);
        if let Some(jobid) = req.get_param("job") {
            match self.factory.profile_of(&jobid, true) {
                Ok(p) => WebResponse::Native(Response::json(&p)),
                Err(e) => WebResponse::BadReq(e.to_string()),
            }
        } else {
            /* For all we skip null values to be faster */
            let all = self.factory.profiles(false);
            WebResponse::Native(Response::json(&all))
        }
    }

    fn handle_joblist(&self, _req: &Request) -> WebResponse {
        let jobs = self.factory.list_jobs();

        match serde_json::to_vec(&jobs) {
            Ok(_v) => WebResponse::Native(Response::json(&jobs)),
            Err(e) => WebResponse::BadReq(e.to_string()),
        }
    }

    fn handle_alarms(&self, _req: &Request) -> WebResponse {
        let trigerred_alarms = self.factory.check_alarms();
        WebResponse::Native(Response::json(&trigerred_alarms))
    }

    fn handle_add_alarms(&self, req: &Request) -> WebResponse {
        #[derive(Deserialize)]
        struct AlarmDef {
            name: String,
            target: String,
            metric: String,
            operation: String,
            value: f64,
        }

        let al: Result<AlarmDef, JsonError> = rouille::input::json_input(req);

        match al {
            Ok(def) => {
                match self.factory.add_alarm(
                    def.name,
                    def.target,
                    def.metric,
                    def.operation,
                    def.value,
                ) {
                    Ok(_) => WebResponse::Success("alarm registered".to_string()),
                    Err(e) => WebResponse::BadReq(e.to_string()),
                }
            }
            Err(e) => WebResponse::BadReq(e.to_string()),
        }
    }

    fn handle_del_alarms(&self, req: &Request) -> WebResponse {
        let (tjob, to_del) = match req.method() {
            "GET" => match (req.get_param("targetjob"), req.get_param("name")) {
                (Some(t), Some(v)) => (t, v),
                _ => {
                    return WebResponse::BadReq("Missing 'name' GET parameter".to_string());
                }
            },
            "POST" => {
                #[derive(Deserialize)]
                struct ToDel {
                    target: String,
                    name: String,
                }
                let al: Result<ToDel, JsonError> = rouille::input::json_input(req);
                match al {
                    Ok(v) => (v.target, v.name),
                    Err(e) => {
                        return WebResponse::BadReq(format!("Failed to parse json {}", e));
                    }
                }
            }
            _ => {
                return WebResponse::BadReq("No such request type".to_string());
            }
        };

        if let Err(e) = self.factory.delete_alarm(&tjob, &to_del) {
            WebResponse::BadReq(format!("Failed to delete {}", e))
        } else {
            WebResponse::Success(format!("Deleted {} from {}", to_del, tjob))
        }
    }

    fn handle_list_alarms(&self, _: &Request) -> WebResponse {
        let alarms = self.factory.list_alarms();
        WebResponse::Native(Response::json(&alarms))
    }

    fn handle_list_profiles(&self, _: &Request) -> WebResponse {
        let prof = self.factory.profile_store.get_profile_list();
        WebResponse::Native(Response::json(&prof))
    }

    fn handle_get_profiles(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("jobid") {
            if let Ok(prof) = self.factory.profile_store.get_profile(&jobid) {
                return WebResponse::Native(Response::json(&prof));
            }
            return WebResponse::BadReq(format!("Failed to get {}", jobid));
        }
        WebResponse::BadReq("A GET parameter jobid must be passed".to_string())
    }

    fn job_id_to_profile(&self, jobid: &str) -> Option<JobProfile> {
        // First assume it is a profile

        if let Ok(prof) = self.factory.profile_store.get_profile(jobid) {
            /* Found */
            Some(prof)
        } else if let Ok(prof) = self.factory.profile_of(jobid, false) {
            Some(prof)
        } else {
            None
        }
    }

    fn handle_extrap_get_jsonl(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("jobid") {
            let prof = if let Some(prof) = self.job_id_to_profile(&jobid) {
                prof
            } else {
                return WebResponse::BadReq("No such jobid".to_string());
            };

            if let Ok(jsonl) = self.factory.profile_store.get_jsonl(&prof.desc) {
                return WebResponse::Native(Response::text(jsonl));
            }
            return WebResponse::BadReq(format!("Failed to get {}", jobid));
        }
        WebResponse::BadReq("A GET parameter for a reference jobid must be passed".to_string())
    }

    fn handle_ftio_get_model(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("jobid") {
            if let Some(metricid) = req.get_param("metricid") {
                let derivate: String;
                if let Some(deriv) = req.get_param("derivate") {
                    derivate = deriv;
                } else {
                    derivate = "".to_string();
                }
                if let Some(model) = self
                    .factory
                    .trace_store
                    .get_metric_freq_model(jobid, derivate + &metricid)
                {
                    return WebResponse::Native(Response::json(&model));
                } else {
                    return WebResponse::BadReq(
                        "This jobid or metric does not have a ftio model stored".to_string(),
                    );
                }
            }
        }
        WebResponse::BadReq("A GET parameter for a reference jobid must be passed".to_string())

        /* if let Some(jobid) = req.get_param("jobid") {
                if let Some(model) = self.factory.trace_store.get_job_freq_model(jobid) {
                    return WebResponse::Native(Response::json(&model));
                } else {
                    return WebResponse::BadReq("No such jobid".to_string());
                }
        }
        WebResponse::BadReq("A GET parameter for a reference jobid must be passed".to_string()) */
    }

    fn handle_ftio_get_args(&self, req: &Request) -> WebResponse {
        match req.method() {
            "GET" => {
                let args = self.factory.ftio_client.get_arguments();
                WebResponse::Native(Response::json(&*args))
            }
            "POST" | "PUT" => match rouille::input::json_input::<crate::ftio::FtioArguments>(req) {
                Ok(new_args) => {
                    let output_store = self.factory.ftio_client.server_logs.clone();
                    let mut logs = output_store.write().unwrap();
                    logs.push(format!("FTIO arguments saved: {:?}", new_args));
                    self.factory.ftio_client.set_arguments(new_args);
                    WebResponse::Success("FTIO args updated".to_string())
                }
                Err(e) => {
                    let output_store = self.factory.ftio_client.server_logs.clone();
                    let mut logs = output_store.write().unwrap();
                    logs.push(format!("Failed to save FTIO arguments: {}", e));
                    WebResponse::BadReq(format!("Invalid FTIO args JSON: {}", e))
                }
            },
            _ => WebResponse::BadReq("Unsupported method".to_string()),
        }
    }

    fn handle_ftio_modified_args(&self, req: &Request) -> WebResponse {
        let badreq = |msg: &str| WebResponse::BadReq(msg.to_string());

        if let Some(jobid) = req.get_param("jobid") {
            if let Some(metricid) = req.get_param("metricid") {
                let derivate: String;
                if let Some(deriv) = req.get_param("derivate") {
                    derivate = deriv;
                } else {
                    derivate = "".to_string();
                }
                if let Some(args_str) = req.get_param("args") {
                    let modified_args =
                        match serde_json::from_str::<crate::ftio::FtioArguments>(&args_str) {
                            Ok(v) => v,
                            Err(e) => return badreq(&format!("Invalid FTIO args JSON: {}", e)),
                        };

                    let export = match self.factory.trace_store.export(&jobid) {
                        Ok(v) => v,
                        Err(_) => return badreq("Could not export trace data"),
                    };

                    let values = match export.metrics.get(&(derivate.clone() + &metricid)) {
                        Some(v) => v,
                        None => {
                            return badreq(&format!(
                                "Metric '{}' not found",
                                &(derivate + &metricid)
                            ))
                        }
                    };

                    let mut single_metric = HashMap::new();
                    single_metric.insert(derivate.clone() + &metricid, values.clone());

                    let ftio_result = match self
                        .factory
                        .ftio_client
                        .send_receive_modified(modified_args, single_metric)
                    {
                        Ok(data) => data,
                        Err(e) => return badreq(&format!("FTIO processing error: {}", e)),
                    };

                    let decoded: Vec<crate::trace::FtioModel> =
                        match rmp_serde::from_slice(&ftio_result) {
                            Ok(v) => v,
                            Err(e) => {
                                return badreq(&format!("Failed to decode FTIO output: {}", e))
                            }
                        };

                    return WebResponse::Native(Response::json(&decoded[0]));
                }
            }
        }
        return WebResponse::BadReq(
            "A GET parameter for jobid, metricid and args must be passed".to_string(),
        );
    }

    fn handle_ftio_logs(&self, _req: &Request) -> WebResponse {
        let logs = self.factory.ftio_client.get_logs();
        WebResponse::Native(Response::json(&logs))
    }

    fn handle_ftio_port(&self, req: &Request) -> WebResponse {
        match req.method() {
            "GET" => {
                if let Some(port) = self.factory.ftio_client.get_port() {
                    WebResponse::Success(port.to_string())
                } else {
                    WebResponse::BadReq("FTIO port not set".to_string())
                }
            }
            "POST" | "PUT" => match rouille::input::json_input::<serde_json::Value>(req) {
                Ok(body) => {
                    if let Some(port_str) = body.get("port").and_then(|v| v.as_str()) {
                        match self.factory.ftio_client.send_new_address(port_str) {
                            Ok(_) => WebResponse::Success("FTIO port updated".to_string()),
                            Err(e) => {
                                WebResponse::BadReq(format!("Failed to set FTIO port: {}", e))
                            }
                        }
                    } else {
                        WebResponse::BadReq("No 'port' field in JSON".to_string())
                    }
                }
                Err(e) => WebResponse::BadReq(format!("Invalid JSON body: {}", e)),
            },
            _ => WebResponse::BadReq("Unsupported method".to_string()),
        }
    }

    fn handle_ftio_all_models(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("jobid") {
            if let Some(models) = self.factory.trace_store.get_job_freq_model(jobid) {
                return WebResponse::Native(Response::json(&models));
            }
            return WebResponse::BadReq(
                "No FTIO models stored for this job — press Run Analysis".to_string(),
            );
        }
        WebResponse::BadReq("jobid parameter required".to_string())
    }

    fn handle_ftio_run_all(&self, req: &Request) -> WebResponse {
        if req.method() != "POST" {
            return WebResponse::BadReq("POST required".to_string());
        }
        let jobid = match req.get_param("jobid") {
            Some(j) => j,
            None => return WebResponse::BadReq("jobid parameter required".to_string()),
        };
        // Only one FTIO analysis at a time per proxy process: the periodic
        // background scrape (scrapper::scrape_ftio) uses this same guard, so an
        // on-demand request that ignored it could race the ZMQ REQ/REP
        // round-trip against a scrape already in flight and hit a send timeout.
        use std::sync::atomic::Ordering;
        if self
            .factory
            .ftio_client
            .in_flight
            .swap(true, Ordering::SeqCst)
        {
            return WebResponse::BadReq(
                "An FTIO analysis is already running on this proxy — try again shortly"
                    .to_string(),
            );
        }
        let result = self
            .factory
            .trace_store
            .generate_ftio_model(&jobid, self.factory.ftio_client.clone());
        self.factory
            .ftio_client
            .in_flight
            .store(false, Ordering::SeqCst);
        match result {
            Ok(_) => {
                if let Some(models) = self.factory.trace_store.get_job_freq_model(jobid) {
                    return WebResponse::Native(Response::json(&models));
                }
                WebResponse::BadReq("FTIO ran but no models were stored".to_string())
            }
            Err(e) => WebResponse::BadReq(format!("FTIO analysis failed: {}", e)),
        }
    }

    fn handle_ftio_run_metric(&self, req: &Request) -> WebResponse {
        if req.method() != "POST" {
            return WebResponse::BadReq("POST required".to_string());
        }
        let jobid = match req.get_param("jobid") {
            Some(j) => j,
            None => return WebResponse::BadReq("jobid parameter required".to_string()),
        };
        let metric = match req.get_param("metric") {
            Some(m) => m,
            None => return WebResponse::BadReq("metric parameter required".to_string()),
        };
        // Same in-flight guard as handle_ftio_run_all — see comment there.
        use std::sync::atomic::Ordering;
        if self
            .factory
            .ftio_client
            .in_flight
            .swap(true, Ordering::SeqCst)
        {
            return WebResponse::BadReq(
                "An FTIO analysis is already running on this proxy — try again shortly"
                    .to_string(),
            );
        }
        let result = self.factory.trace_store.generate_ftio_model_for_metric(
            &jobid,
            &metric,
            self.factory.ftio_client.clone(),
        );
        self.factory
            .ftio_client
            .in_flight
            .store(false, Ordering::SeqCst);
        match result {
            Ok(_) => WebResponse::Native(Response::json(
                &serde_json::json!({"ok": true, "metric": metric}),
            )),
            Err(e) => {
                WebResponse::BadReq(format!("FTIO analysis failed for {}: {}", metric, e))
            }
        }
    }

    fn handle_ftio_progress(&self, req: &Request) -> WebResponse {
        let jobid = match req.get_param("jobid") {
            Some(j) => j,
            None => return WebResponse::BadReq("jobid parameter required".to_string()),
        };
        let (processed, total) = self.factory.trace_store.get_ftio_progress(&jobid);
        WebResponse::Native(Response::json(
            &serde_json::json!({"processed": processed, "total": total}),
        ))
    }

    fn handle_extrap_get_model(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("jobid") {
            let prof = if let Some(prof) = self.job_id_to_profile(&jobid) {
                prof
            } else {
                return WebResponse::BadReq("No such jobid".to_string());
            };

            if let Ok(model) = self.factory.profile_store.extrap_model_list(&prof.desc) {
                return WebResponse::Native(Response::json(&model));
            }
            return WebResponse::BadReq(format!("Failed to get {}", jobid));
        }
        WebResponse::BadReq("A GET parameter for a reference jobid must be passed".to_string())
    }

    fn handle_extrap_get_model_for(&self, req: &Request) -> WebResponse {
        if let Some(jobids) = req.get_param("jobids") {
            let job_list: Vec<&str> = jobids.split(',').collect();

            let profiles: Vec<JobProfile> = job_list
                .iter()
                .filter_map(|v| self.job_id_to_profile(v))
                .collect();

            /* Make sure we had all the jobids */
            if job_list.len() != profiles.len() {
                let profiles_id: Vec<String> =
                    profiles.iter().map(|v| v.desc.jobid.clone()).collect();
                return WebResponse::BadReq(format!(
                    "Requested Jobs {:?} (count = {}) and only retrieved {:?} (count = {})",
                    job_list,
                    job_list.len(),
                    profiles_id,
                    profiles.len()
                ));
            }
        }

        WebResponse::BadReq(
            "A GET parameter for a reference jobid (or a comma separated list of) must be passed"
                .to_string(),
        )
    }

    fn handle_get_json_trace(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("jobid") {
            if let Ok(jsontrace) = self.factory.trace_store.export(&jobid) {
                return WebResponse::Native(Response::json(&jsontrace));
            }
            return WebResponse::BadReq(format!("Failed to get {}", jobid));
        }
        WebResponse::BadReq("A GET parameter jobid must be passed".to_string())
    }

    fn handle_extrap_plot_model(&self, req: &Request) -> WebResponse {
        let (jobid, metric, start, end, step) = match req.method() {
            "GET" => match (
                req.get_param("jobid"),
                req.get_param("metric"),
                req.get_param("start"),
                req.get_param("end"),
                req.get_param("step"),
            ) {
                (Some(jobid), Some(metric), Some(start), Some(end), step) => {
                    let step = if let Some(sstep) = step {
                        if let Ok(step) = sstep.parse::<f64>() {
                            step
                        } else {
                            return WebResponse::BadReq(
                                "Failed to parse the step parameter as an integer".to_string(),
                            );
                        }
                    } else {
                        1.0
                    };

                    let (start, end) =
                        if let (Ok(start), Ok(end)) = (start.parse::<f64>(), end.parse::<f64>()) {
                            (start, end)
                        } else {
                            return WebResponse::BadReq(
                                "Failed to parse the start/end parameter as an integer".to_string(),
                            );
                        };

                    (jobid, metric, start, end, step)
                }
                _ => {
                    return WebResponse::BadReq("Missing 'name' GET parameter".to_string());
                }
            },
            "POST" => {
                #[derive(Deserialize, Debug)]
                struct ToDel {
                    jobid: String,
                    metric: String,
                    start: f64,
                    end: f64,
                    step: Option<f64>,
                }
                let al: Result<ToDel, JsonError> = rouille::input::json_input(req);
                match al {
                    Ok(v) => {
                        let step = if let Some(step) = v.step { step } else { 1.0 };
                        (v.jobid, v.metric, v.start, v.end, step)
                    }
                    Err(e) => {
                        log::error!("Failed to process plot : {}", e);
                        return WebResponse::BadReq(format!("Failed to parse json {}", e));
                    }
                }
            }
            _ => {
                return WebResponse::BadReq("No such request type".to_string());
            }
        };

        let step = if let Some(sstep) = req.get_param("step") {
            if let Ok(step) = sstep.parse::<f64>() {
                step
            } else {
                return WebResponse::BadReq(
                    "Failed to parse the step parameter as an integer".to_string(),
                );
            }
        } else {
            1.0
        };

        let prof = if let Some(prof) = self.job_id_to_profile(&jobid) {
            prof
        } else {
            return WebResponse::BadReq("No such jobid".to_string());
        };

        let range: Vec<f64> = match gen_range(start, end, step) {
            Ok(range) => range,
            Err(e) => {
                return WebResponse::BadReq(format!("Failed to generate range {}", e));
            }
        };

        match self
            .factory
            .profile_store
            .extrap_model_plot(&prof.desc, metric, &range)
        {
            Ok(model) => return WebResponse::Native(Response::json(&model)),
            Err(e) => WebResponse::BadReq(format!("Failed to plot {}", e)),
        }
    }

    fn handle_profile_points(&self, req: &Request) -> WebResponse {
        if let Some(jobid) = req.get_param("jobid") {
            let prof = if let Some(prof) = self.job_id_to_profile(&jobid) {
                prof
            } else {
                return WebResponse::BadReq("No such jobid".to_string());
            };

            match self
                .factory
                .profile_store
                .generate_profile_points(&prof.desc)
            {
                Ok(ret) => return WebResponse::Native(Response::json(&ret)),
                Err(e) => return WebResponse::BadReq(e.to_string()),
            }
        }

        WebResponse::BadReq("A GET parameter for a reference jobid must be passed".to_string())
    }

    fn handle_list_profiles_per_cmd(&self, _: &Request) -> WebResponse {
        let prof = self.factory.profile_store.gather_by_command();
        WebResponse::Native(Response::json(&prof))
    }

    fn serve_static_file(&self, url: &str) -> WebResponse {
        /* remove slash before */
        assert!(url.starts_with('/'));

        let url = url[1..].to_string();

        if let Some(file) = self.static_files.get(&url) {
            /* Handle HTML templating on the fly */
            let data = if url.ends_with(".html") {
                let header = self.static_files.get("header.html.in").unwrap();
                let footer = self.static_files.get("footer.html.in").unwrap();
                concat_slices([header.data, file.data, footer.data])
            } else {
                file.data.to_vec()
            };

            WebResponse::StaticHtml(url, file.mime_type, data)
        } else {
            log::warn!("{} {}", "No such file".red(), url);
            WebResponse::NoSuchDoc()
        }
    }

    fn parse_url(surl: &str) -> (String, String) {
        let url = surl[1..].to_string();

        assert!(surl.starts_with('/'));

        let path = Path::new(&url);

        let segments: Vec<String> = path
            .iter()
            .map(|v| v.to_string_lossy().to_string())
            .collect();

        if segments.len() == 1 {
            /* Only a single entry /metric/ */
            return (segments[0].to_string(), "".to_string());
        } else if segments.is_empty() {
            /* Only / */
            return ("/".to_string(), "".to_string());
        }

        let prefix = segments
            .iter()
            .take(segments.len() - 1)
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("/");
        let resource = segments.last().take().unwrap().to_string();

        (prefix, resource)
    }

    pub(crate) fn run_blocking(self) {
        let hostname = hostname();
        log::info!(
            "Proxy webserver listening on http://{}:{}",
            hostname,
            self.port
        );

        rouille::start_server(format!("0.0.0.0:{}", self.port), move |request| {
            let url = request.url();

            let (prefix, resource) = Web::parse_url(&url);

            log::trace!(
                "GET {} mapped to ({} , {})",
                request.raw_url(),
                prefix.red(),
                resource.yellow()
            );

            let resp: WebResponse = match prefix.as_str() {
                "/" => self.serve_static_file("/index.html"),
                "set" => self.handle_set(request),
                "accumulate" => self.handle_accumulate(request),
                "push" => self.handle_push(request),
                "metrics" => self.handle_metrics(request),
                "procs" => self.handle_procs(request),
                "ranks" => self.handle_ranks(request),
                "job" => match resource.as_str() {
                    "list" => self.handle_joblist(request),
                    "" => self.handle_job(request),
                    _ => WebResponse::BadReq(url),
                },
                "queue" => match resource.as_str() {
                    "list" => self.handle_queue(request),
                    "model" => self.handle_queue_model(request),
                    _ => WebResponse::BadReq(url),
                },
                "trace" => match resource.as_str() {
                    "list" => self.handle_tracelist(request),
                    "read" => self.handle_traceread(request),
                    "plot" => self.handle_traceplot(request),
                    "metrics" => self.handle_tracemetrics(request),
                    "size" => self.handle_tracesize(request),
                    "json" => self.handle_get_json_trace(request),
                    "ftio" => self.handle_ftio_get_model(request),
                    _ => WebResponse::BadReq(url),
                },
                "profiles" => match resource.as_str() {
                    "" => self.handle_list_profiles(request),
                    "get" => self.handle_get_profiles(request),
                    "percmd" => self.handle_list_profiles_per_cmd(request),
                    "extrap" => self.handle_extrap_get_jsonl(request),
                    "points" => self.handle_profile_points(request),
                    _ => WebResponse::BadReq(url),
                },
                "model" => match resource.as_str() {
                    "download" => self.handle_extrap_get_jsonl(request),
                    "get" => self.handle_extrap_get_model(request),
                    "plot" => self.handle_extrap_plot_model(request),
                    _ => WebResponse::BadReq(url),
                },
                "ftio" => match resource.as_str() {
                    "args" => self.handle_ftio_get_args(request),
                    "modified_args" => self.handle_ftio_modified_args(request),
                    "logs" => self.handle_ftio_logs(request),
                    "port" => self.handle_ftio_port(request),
                    "all_models" => self.handle_ftio_all_models(request),
                    "run_all" => self.handle_ftio_run_all(request),
                    "run_metric" => self.handle_ftio_run_metric(request),
                    "progress" => self.handle_ftio_progress(request),
                    _ => WebResponse::BadReq(url),
                },
                "pivot" => self.handle_pivot(request),
                "topo" => self.handle_topo(request),
                "join" => match resource.as_str() {
                    "" => self.handle_join(request),
                    "list" => self.handle_join_list(request),
                    "multiple" => self.handle_join_multiple(request),
                    _ => WebResponse::BadReq(url),
                },
                "remove" => self.handle_remove(request),
                "leave" => self.handle_leave(request),
                "disconnect" => self.handle_disconnect(request),
                "period" => self.handle_period(request),
                "alarms" => match resource.as_str() {
                    "" => self.handle_alarms(request),
                    "add" => self.handle_add_alarms(request),
                    "del" => self.handle_del_alarms(request),
                    "list" => self.handle_list_alarms(request),
                    _ => WebResponse::BadReq(url),
                },
                _ => self.serve_static_file(url.as_str()),
            };

            resp.serialize()
        });
    }
}

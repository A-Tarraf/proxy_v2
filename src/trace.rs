use std::io::{self, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::{
    collections::HashMap,
    error::Error,
    fs::{remove_file, File, OpenOptions},
    os::unix::prelude::FileExt,
    path::{Path, PathBuf},
    sync::{
        mpsc::{channel, Sender},
        Arc, Mutex, RwLock,
    },
    thread,
    time::Duration,
};

use rayon::{
    iter::{IntoParallelRefIterator, ParallelIterator},
    slice::ParallelSlice,
};
use serde::{Deserialize, Serialize};
use serde_binary::binary_stream;

use zmq::{self, Context};

use crate::ftio::FtioClient;
use crate::{
    exporter::ExporterFactory,
    proxy_common::{check_prefix_dir, list_files_with_ext_in, unix_ts, ProxyErr},
    proxywireprotocol::{max_f64, min_f64, CounterSnapshot, CounterType, JobDesc, JobProfile},
};

use crate::proxy_common::derivate_time_serie;
use crate::proxy_common::offset_time_serie;

/// Trace files are written by one background thread so that sampling never
/// waits on the file system: on GPFS a write or stat can block for tens of
/// seconds while an application allocates a large file, which used to stop
/// the proxy from sampling (and its parent from scraping it) for that long.
/// The in-memory TraceData stays the source for live reads; the files only
/// have to be complete at the end, which flush_trace_writer() ensures.
enum TraceWrite {
    /// Append already encoded frames to a file
    Append(PathBuf, Vec<u8>),
    /// Replace a file with already encoded frames (trace folding)
    Replace(PathBuf, Vec<u8>),
    /// Reply once every earlier write is done
    Flush(Sender<()>),
}

fn trace_writer_loop(rx: std::sync::mpsc::Receiver<TraceWrite>) {
    for op in rx {
        let res = match op {
            /* No create: TraceState::new creates the file, and a trace removed
             * by TraceView::clear must not come back from queued writes */
            TraceWrite::Append(path, data) => OpenOptions::new()
                .append(true)
                .open(&path)
                .and_then(|mut fd| fd.write_all(&data))
                .map_err(|e| (path, e)),
            TraceWrite::Replace(path, data) => {
                /* Write aside then rename so a reader never sees a partial trace */
                let mut tmp = path.clone().into_os_string();
                tmp.push(".fold");
                let tmp = PathBuf::from(tmp);
                std::fs::write(&tmp, &data)
                    .and_then(|_| std::fs::rename(&tmp, &path))
                    .map_err(|e| (path, e))
            }
            TraceWrite::Flush(done) => {
                let _ = done.send(());
                Ok(())
            }
        };
        if let Err((path, e)) = res {
            log::error!("Failed to write trace {}: {}", path.to_string_lossy(), e);
        }
    }
}

lazy_static::lazy_static! {
    static ref TRACE_WRITER: Mutex<Sender<TraceWrite>> = {
        let (tx, rx) = channel();
        thread::spawn(move || trace_writer_loop(rx));
        Mutex::new(tx)
    };
}

fn queue_trace_write(op: TraceWrite) {
    if TRACE_WRITER.lock().unwrap().send(op).is_err() {
        log::error!("Trace writer thread is gone");
    }
}

/// Wait until all queued trace writes reached the files, at most `timeout`.
/// Returns false on timeout.
pub(crate) fn flush_trace_writer(timeout: Duration) -> bool {
    let (tx, rx) = channel();
    queue_trace_write(TraceWrite::Flush(tx));
    rx.recv_timeout(timeout).is_ok()
}

/// Marker segment of the virtual dewrapped-bandwidth metrics derived from
/// `___size___`/`___time___` counter pairs.
pub(crate) const DEWRAP_SEGMENT: &str = "___bandwidth_dewrap___";

/// Reconstruct wall-clock bandwidth from cumulative `___size___`/`___time___`
/// counters. The MPI wrapper accounts a call's bytes and duration only when
/// the call returns, so a burst normally shows up as a spike at the completion
/// sample. Here each burst is spread back over its estimated wall-clock span
/// (Δtime divided by the concurrent ranks) so the start point is right and the
/// value is the aggregate bytes/s during the burst. Derived on demand — the
/// stored trace is never rewritten.
///
/// The divisor is min(ranks, calls completed in the sample) when the call
/// count (`___hits___`) is given: if only some ranks finish in a sample, Δtime
/// holds only their in-call time, and dividing by every rank of the job would
/// shrink the span (one slow rank's 4 s call spread over 1 s with 4 ranks).
/// Synchronous ranks (Δhits = ranks) and ranks issuing several calls per
/// sample (Δhits > ranks) keep the plain rank divisor.
pub(crate) fn dewrap_bandwidth(
    size: &[(f64, f64)],
    time: &[(f64, f64)],
    ranks: Option<&[(f64, f64)]>,
    hits: Option<&[(f64, f64)]>,
) -> Vec<(f64, f64)> {
    if size.len() < 2 {
        return size.iter().map(|(t, _)| (*t, 0.0)).collect();
    }

    /* Last value at or before ts */
    let value_at = |serie: &[(f64, f64)], ts: f64| -> Option<f64> {
        let idx = serie.partition_point(|p| p.0 <= ts);
        if idx == 0 {
            None
        } else {
            Some(serie[idx - 1].1)
        }
    };

    let ts0 = size[0].0;
    /* Bytes landing in bin k, which spans (size[k-1].0 .. size[k].0] */
    let mut bytes = vec![0.0f64; size.len()];

    for k in 1..size.len() {
        let (ts, sz) = size[k];
        let prev_ts = size[k - 1].0;
        let ds = sz - size[k - 1].1;
        if ds <= 0.0 {
            continue;
        }
        let dt = match (value_at(time, ts), value_at(time, prev_ts)) {
            (Some(cur), Some(prev)) => cur - prev,
            _ => 0.0,
        };
        let mut n = ranks
            .and_then(|r| value_at(r, ts))
            .unwrap_or(1.0)
            .round()
            .max(1.0);
        if let Some(h) = hits {
            /* Before its first point the call counter was 0 */
            let calls = value_at(h, ts).unwrap_or(0.0) - value_at(h, prev_ts).unwrap_or(0.0);
            if calls >= 1.0 {
                n = n.min(calls.round());
            }
        }
        let start = (ts - dt / n).max(ts0);
        let span = ts - start;
        if dt <= 1e-9 || span <= 1e-9 {
            /* No duration info: keep completion attribution */
            bytes[k] += ds;
            continue;
        }
        /* Spread ds over the bins overlapping [start, ts] */
        let mut j = size.partition_point(|p| p.0 <= start).max(1);
        while j <= k {
            let lo = size[j - 1].0.max(start);
            let hi = size[j].0.min(ts);
            if hi > lo {
                bytes[j] += ds * (hi - lo) / span;
            }
            j += 1;
        }
    }

    /* Each point carries the rate of the interval STARTING at its timestamp
     * (sample-and-hold until the next point); a final zero closes the hold.
     * This anchors bursts at their reconstructed start instead of one bin
     * late. */
    let mut out = Vec::with_capacity(size.len());
    for k in 1..size.len() {
        let w = size[k].0 - size[k - 1].0;
        out.push((size[k - 1].0, if w > 1e-9 { bytes[k] / w } else { 0.0 }));
    }
    out.push((size[size.len() - 1].0, 0.0));
    out
}

/**********************
 * JSON TRACE SUPPORT *
 **********************/
#[derive(Serialize, Clone)]
pub struct TraceExport {
    pub infos: TraceInfo,
    pub metrics: HashMap<String, Vec<(f64, f64)>>,
}

impl TraceExport {
    pub fn new(infos: TraceInfo, traces: &TraceView) -> Result<TraceExport, Box<dyn Error>> {
        let mut ret = TraceExport {
            infos,
            metrics: HashMap::new(),
        };

        ret.load(traces)?;

        Ok(ret)
    }

    pub fn set(&mut self, name: String, values: Vec<(f64, f64)>) -> Result<(), ProxyErr> {
        self.metrics.insert(name, values);
        Ok(())
    }

    fn load(&mut self, traces: &TraceView) -> Result<(), Box<dyn Error>> {
        let metrics = traces.metrics(&self.infos.desc.jobid)?;
        let full_data = traces.full_read(&self.infos.desc.jobid)?;

        let mut offset: Option<f64> = None;

        /* Get the minimum timestamp on series */
        full_data.series.iter().for_each(|(_, counter_vec)| {
            if let Some((ts, _)) = counter_vec.first() {
                match offset {
                    Some(v) => {
                        if *ts < v {
                            offset = Some(*ts);
                        }
                    }
                    None => offset = Some(*ts),
                }
            }
        });

        let offset = offset.unwrap_or(0.0);

        // Define a type alias for the inner tuple
        type MetricTuple = (f64, f64);

        // Define a type alias for the main vector
        type CollectedMetrics = Vec<(String, Vec<MetricTuple>, Vec<MetricTuple>)>;

        /* Now for all metrics we get the data and its derivate and we store in the output hashtable */
        let collected_metrics: CollectedMetrics = metrics
            .par_iter()
            .filter_map(|m| {
                let id = if let Some(m) = full_data.counters.get(m) {
                    m.id
                } else {
                    /* Virtual metrics (dewrapped bandwidth) have no stored series */
                    return None;
                };

                let mut data = if let Some(d) = full_data.series.get(&id) {
                    TraceView::to_time_serie(d)
                } else {
                    return None;
                };

                /* Fix temporal offset */
                offset_time_serie(&mut data, offset);

                /* Derivate the data  */
                let deriv = derivate_time_serie(&data);

                Some((m.clone(), data, deriv))
            })
            .collect();

        for (m, data, deriv) in collected_metrics {
            self.set(m.clone(), data)?;
            self.set(format!("deriv__{}", m), deriv)?;
        }

        /* Virtual dewrapped-bandwidth metrics are deliberately NOT exported:
         * FTIO derivates every non-deriv series, which would mangle an
         * already-derived rate. FTIO reconstructs them itself when passed
         * --dewrap (via the FTIO custom arguments). */

        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct TraceHeader {
    desc: JobDesc,
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct TraceCounter {
    id: u64,
    value: CounterType,
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct TraceCounterMetadata {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) doc: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) enum TraceFrame {
    Desc {
        ts: f64,
        desc: JobDesc,
    },
    CounterMetadata {
        ts: f64,
        metadata: TraceCounterMetadata,
    },
    Counters {
        ts: f64,
        counters: Vec<TraceCounter>,
    },
}

impl TraceFrame {
    fn ts(&self) -> f64 {
        match *self {
            TraceFrame::Desc { ts, desc: _ } => ts,
            TraceFrame::CounterMetadata { ts, metadata: _ } => ts,
            TraceFrame::Counters { ts, counters: _ } => ts,
        }
    }

    fn desc(self) -> Result<JobDesc, ProxyErr> {
        match self {
            TraceFrame::Desc { ts: _, desc } => Ok(desc),
            _ => Err(ProxyErr::new("Frame is not a jobdesc")),
        }
    }

    fn mergecounters(first: Vec<TraceCounter>, second: &Vec<TraceCounter>) -> Vec<TraceCounter> {
        let first = first.iter().map(|v| (v.id, v)).collect::<HashMap<_, _>>();

        let ret: Vec<TraceCounter> = second
            .par_iter()
            .map(|v| {
                let ret = if let Some(prev) = first.get(&v.id) {
                    match v.value {
                        CounterType::Counter { ts, value } => match prev.value {
                            CounterType::Counter { ts: _, value: _ } => TraceCounter {
                                id: v.id,
                                value: CounterType::Counter { ts, value },
                            },
                            CounterType::Gauge { .. } => unreachable!(),
                        },
                        CounterType::Gauge {
                            min,
                            max,
                            hits,
                            total,
                        } => match prev.value {
                            CounterType::Gauge {
                                min: min2,
                                max: max2,
                                hits: hits2,
                                total: total2,
                            } => TraceCounter {
                                id: v.id,
                                value: CounterType::Gauge {
                                    min: min_f64(min, min2),
                                    max: max_f64(max, max2),
                                    hits: hits + hits2,
                                    total: total + total2,
                                },
                            },
                            CounterType::Counter { .. } => unreachable!(),
                        },
                    }
                } else {
                    v.clone()
                };
                ret
            })
            .collect();

        ret
    }

    fn sum(self, other: &TraceFrame) -> Result<TraceFrame, ProxyErr> {
        match self {
            TraceFrame::Counters { ts, counters } => match other {
                TraceFrame::Counters {
                    ts: tsb,
                    counters: countersb,
                } => Ok(TraceFrame::Counters {
                    /* Counters keep the later value, so the merged sample
                     * belongs to the later time; the mean would move every
                     * counter half a period early */
                    ts: *tsb,
                    counters: TraceFrame::mergecounters(counters, countersb),
                }),
                _ => unreachable!("This function must take a counter"),
            },
            _ => unreachable!("This function must take a counter"),
        }
    }

    fn is_counters(&self) -> bool {
        matches!(self, TraceFrame::Counters { .. })
    }

    #[allow(unused)]
    fn is_desc(&self) -> bool {
        matches!(self, TraceFrame::Desc { .. })
    }

    fn is_metadata(&self) -> bool {
        matches!(self, TraceFrame::CounterMetadata { .. })
    }
}

#[derive(Clone)]
pub(crate) struct TraceData {
    pub(crate) counters: HashMap<String, TraceCounterMetadata>,
    pub(crate) desc: TraceFrame,
    pub(crate) frames: Vec<TraceFrame>,
    pub(crate) series: HashMap<u64, Vec<(f64, CounterType)>>,
}

impl TraceData {
    fn clear(&mut self) {
        self.counters.clear();
        self.series.clear();
        self.frames = Vec::new();
    }

    fn push_counters(&mut self, ts: f64, counters: &Vec<TraceCounter>) {
        for c in counters {
            let counter_vec = self.series.entry(c.id).or_default();

            counter_vec.push((ts, c.value.clone()));
        }
    }

    fn append_data(&mut self, frames: &mut Vec<TraceFrame>) {
        for frame in frames.iter() {
            match frame {
                TraceFrame::Desc { ts: _, desc: _ } => {
                    self.desc = frame.clone();
                }
                TraceFrame::CounterMetadata { ts: _, metadata } => {
                    self.counters
                        .insert(metadata.name.clone(), metadata.clone());
                }
                TraceFrame::Counters { ts, counters } => {
                    self.push_counters(*ts, counters);
                }
            }
        }

        self.frames.append(frames);
    }

    #[allow(unused)]
    fn new(desc: TraceFrame, frames: &mut Vec<TraceFrame>) -> TraceData {
        let mut ret = TraceData::empty(&desc);
        ret.append_data(frames);
        ret
    }

    fn empty(desc: &TraceFrame) -> TraceData {
        TraceData {
            counters: HashMap::new(),
            desc: desc.clone(),
            frames: Vec::new(),
            series: HashMap::new(),
        }
    }

    fn push(&mut self, frame: TraceFrame) {
        let mut v = vec![frame];
        self.append_data(&mut v);
    }
}

/// This is the trace state main handle to a trace
/// when writing to it and when reading from it
/// The trace is read lazily only and the
/// TraceData if filled when read_all is called
#[allow(unused)]
struct TraceState {
    /// Was the trace loaded already ?
    loaded: bool,
    /// Current size of the trace
    size: u64,
    /// Maximum size of the trace
    max_size: usize,
    /// Timestamp of the last write to the trace
    lastwrite: f64,
    /// Path of the trace
    path: PathBuf,

    /// Current counter identifier of the trace
    current_counter_id: u64,

    /// Read state
    trace_data: TraceData,

}

impl TraceState {
    fn open(&self, create: bool) -> Result<File, std::io::Error> {
        if create {
            OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .open(&self.path)
        } else {
            OpenOptions::new().read(true).append(true).open(&self.path)
        }
    }

    fn len(&self) -> Result<u64, Box<dyn Error>> {
        let fd = self.open(false)?;
        Ok(fd.metadata()?.len())
    }

    fn desc_from_file(path: &PathBuf) -> Result<JobDesc, Box<dyn Error>> {
        let mut fd = File::open(path)?;
        let (data, _) = Self::read_frame_at(&mut fd, 0)?;

        if let Some(frame) = data {
            return Ok(frame.desc()?);
        }

        Err(ProxyErr::newboxed(
            "First frame of the trace is not a trace description",
        ))
    }

    fn desc(&mut self) -> Result<JobDesc, Box<dyn Error>> {
        TraceState::desc_from_file(&self.path)
    }

    fn offset_of_last_frame_start(fd: &mut File) -> Result<u64, Box<dyn Error>> {
        let total_size = fd.metadata()?.len();
        let mut offset = 0;
        loop {
            let mut size: [u8; 8] = [0; 8];
            fd.read_exact_at(&mut size, offset)?;
            let size = u64::from_le_bytes(size);

            offset += 8;

            match (offset + size).cmp(&total_size) {
                std::cmp::Ordering::Equal => {
                    return Ok(offset - 8);
                }
                std::cmp::Ordering::Greater => {
                    return Err(ProxyErr::newboxed(
                        "Overrun of the file when scanning for EOF",
                    ));
                }
                _ => {}
            }

            offset += size;
        }
    }

    fn read_last(&mut self) -> Result<Option<TraceFrame>, Box<dyn Error>> {
        let mut fd = self.open(false)?;
        let off = Self::offset_of_last_frame_start(&mut fd)?;
        if off == (fd.metadata()?.len() - 1) {
            /* This is an empty frame */
            return Ok(None);
        }
        let (data, _) = Self::read_frame_at(&mut fd, off)?;
        Ok(data)
    }

    fn read_frame_at(fd: &mut File, off: u64) -> Result<(Option<TraceFrame>, u64), Box<dyn Error>> {
        let mut data: Vec<u8> = Vec::new();
        let mut current_offset = off;

        /* We expect an 8 bytes integer at the start */
        let mut len_data: [u8; 8] = [0; 8];
        if fd.read_at(&mut len_data, current_offset)? == 0 {
            /* EOF */
            return Ok((None, current_offset));
        }
        current_offset += 8;

        let mut left_to_read = u64::from_le_bytes(len_data);

        loop {
            let block_size = if left_to_read < 1024 {
                left_to_read as usize
            } else {
                1024
            };

            let mut buff: [u8; 1024] = [0; 1024];
            let len = fd.read_at(&mut buff[..block_size], current_offset)?;

            for c in buff.iter().take(len) {
                current_offset += 1;
                left_to_read -= 1;

                data.push(*c);

                if left_to_read == 0 {
                    let frame: TraceFrame =
                        serde_binary::from_slice(&data, binary_stream::Endian::Little)?;
                    return Ok((Some(frame), current_offset));
                }
            }
        }
    }

    fn check_counter(&mut self, counters: &[CounterSnapshot]) -> Vec<TraceFrame> {
        let mut ret: Vec<TraceFrame> = Vec::new();

        for c in counters.iter() {
            if !self.trace_data.counters.contains_key(&c.name) {
                let metadata = TraceCounterMetadata {
                    id: self.current_counter_id,
                    name: c.name.to_string(),
                    doc: c.doc.to_string(),
                };

                self.current_counter_id += 1;

                self.trace_data
                    .counters
                    .insert(c.name.to_string(), metadata.clone());

                let frame = TraceFrame::CounterMetadata {
                    ts: unix_ts() as f64 / 1000.0,
                    metadata,
                };

                ret.push(frame)
            }
        }
        ret
    }

    fn counter_id(&self, counter: &CounterSnapshot) -> Option<u64> {
        if let Some(c) = self.trace_data.counters.get(&counter.name) {
            return Some(c.id);
        }

        None
    }

    /// Append a frame as on disk: 8 bytes little-endian length, then the frame
    fn encode_frame(out: &mut Vec<u8>, frame: &TraceFrame) -> Result<(), Box<dyn Error>> {
        let buff: Vec<u8> = serde_binary::to_vec(&frame, binary_stream::Endian::Little)?;
        out.extend_from_slice(&(buff.len() as u64).to_le_bytes());
        out.extend_from_slice(&buff);
        Ok(())
    }

    /// Queue frames for the trace file; self.size tracks the file size
    fn write_frames(&mut self, frames: &[TraceFrame]) -> Result<(), Box<dyn Error>> {
        if frames.is_empty() {
            return Ok(());
        }

        let mut data = Vec::new();
        for f in frames.iter() {
            Self::encode_frame(&mut data, f)?;
        }

        self.lastwrite = unix_ts() as f64 / 1000.0;
        self.size += data.len() as u64;
        queue_trace_write(TraceWrite::Append(self.path.clone(), data));

        Ok(())
    }

    fn fold(&mut self) -> Result<(), Box<dyn Error>> {
        let desc = self.trace_data.desc.clone();

        let mut meta: Vec<TraceFrame> = self
            .trace_data
            .frames
            .iter()
            .filter(|v| v.is_metadata())
            .cloned()
            .collect();

        let counters: Vec<TraceFrame> = self
            .trace_data
            .frames
            .iter()
            .filter(|v| v.is_counters())
            .cloned()
            .collect();

        let mut newcounters: Vec<TraceFrame> = counters
            .par_chunks(2)
            .flat_map(|chunk| {
                if chunk.len() == 2 {
                    let sa = chunk[0].clone();
                    sa.sum(&chunk[1]).ok()
                } else {
                    /* Keep an odd last sample: it holds the newest values */
                    Some(chunk[0].clone())
                }
            })
            .collect();

        /* Now rewrite it all: desc first, then all metadata, and counters */
        let mut data = Vec::new();
        Self::encode_frame(&mut data, &desc)?;
        for v in meta.iter().chain(newcounters.iter()) {
            Self::encode_frame(&mut data, v)?;
        }
        self.size = data.len() as u64;
        queue_trace_write(TraceWrite::Replace(self.path.clone(), data));

        /* Update in memory state */
        self.trace_data.clear();
        self.trace_data.append_data(&mut meta);
        self.trace_data.append_data(&mut newcounters);

        Ok(())
    }

    fn push(&mut self, counters: Vec<CounterSnapshot>) -> Result<bool, Box<dyn Error>> {
        /* No bandwidth gauge is stored: the virtual ___bandwidth_dewrap___
         * metrics (see dewrap_bandwidth) are derived from the size/time
         * counters on demand and supersede the old ___bandwidth___ gauge,
         * whose Δsize/Δtime was the per-rank in-call speed with bursts
         * attributed to their completion sample. */
        let mut new_counters: Vec<TraceFrame> = self.check_counter(&counters);

        self.write_frames(&new_counters)?;
        self.trace_data.append_data(&mut new_counters);

        /* Generate all counters */
        let counters: Vec<TraceCounter> = counters
            .iter()
            .map(|v| TraceCounter {
                id: self.counter_id(v).unwrap(),
                value: v.ctype.clone(),
            })
            .collect();

        let ts = unix_ts() as f64 / 1000.0; //counters.first().map(|v| v.value.ts()).unwrap_or(unix_ts());

        let frame = TraceFrame::Counters { ts, counters };

        /* Add to file */
        self.write_frames(std::slice::from_ref(&frame))?;
        /* Add to in-memory state */
        self.trace_data.push(frame);

        if self.size as usize > self.max_size {
            self.fold()?;
            return Ok(true);
        }

        Ok(false)
    }

    fn read_all(&mut self) -> Result<Vec<TraceFrame>, Box<dyn Error>> {
        let mut frames = Vec::new();

        let mut fd = self.open(false)?;

        /* First frame is the desc */
        let mut current_offset: u64 = 0;
        let mut frame: Option<TraceFrame>;

        loop {
            (frame, current_offset) = Self::read_frame_at(&mut fd, current_offset)?;

            if frame.is_none() {
                return Ok(frames);
            }

            /* Full frame */
            frames.push(frame.unwrap());
        }
    }

    fn new(path: &Path, job: &JobDesc, max_size: usize) -> Result<TraceState, Box<dyn Error>> {
        // First thing save the jobdesc
        let desc = TraceFrame::Desc {
            ts: unix_ts() as f64 / 1000.0,
            desc: job.clone(),
        };

        let mut ret = TraceState {
            loaded: true, // Trace is new thus already loaded
            size: 0,
            max_size,
            lastwrite: 0.0,
            path: path.to_path_buf(),
            current_counter_id: 0,
            trace_data: TraceData::empty(&desc),
        };

        /* Create the file now so that Trace::new sees it exists */
        drop(ret.open(true)?);
        ret.write_frames(std::slice::from_ref(&desc))?;

        Ok(ret)
    }

    fn from(path: &Path, max_size: usize) -> Result<TraceState, Box<dyn Error>> {
        let desc = TraceState::desc_from_file(&path.to_path_buf())?;

        let desc = TraceFrame::Desc {
            ts: unix_ts() as f64,
            desc: desc.clone(),
        };

        let mut ret = TraceState {
            loaded: false, // Trace is not loaded already
            size: 0,
            max_size,
            lastwrite: 0.0,
            path: path.to_path_buf(),
            current_counter_id: 0,
            trace_data: TraceData::empty(&desc),
        };

        let lastframe = ret.read_last()?;

        ret.size = ret.len()?;

        if let Some(f) = lastframe {
            ret.lastwrite = f.ts();
        }

        Ok(ret)
    }

    fn load(&mut self) -> Result<(), Box<dyn Error>> {
        if !self.loaded {
            let mut frames = self.read_all()?;
            self.trace_data.clear();
            self.trace_data.append_data(&mut frames);
            self.loaded = true;
        }
        Ok(())
    }

    fn metrics(&mut self) -> Result<Vec<String>, Box<dyn Error>> {
        self.load()?;
        Ok(self.trace_data.counters.keys().cloned().collect())
    }
}

pub(crate) struct Trace {
    desc: JobDesc,
    state: Mutex<TraceState>,
    done: RwLock<bool>,
}

impl Trace {
    fn new_from_file(file: &String) -> Result<Trace, Box<dyn Error>> {
        let path = Path::new(&file);
        let mut state = TraceState::from(path, 0)?;
        let mut desc = state.desc()?;
        /* Assume end time is the last profile write ~1 sec exact */
        if state.lastwrite != 0.0 {
            desc.end_time = state.lastwrite as u64;
        }
        Ok(Trace {
            desc,
            state: Mutex::new(state),
            done: RwLock::new(false),
        })
    }

    fn name(prefix: &Path, desc: &JobDesc) -> PathBuf {
        let mut path = prefix.to_path_buf();
        path.push(format!("{}.trace", desc.jobid));
        path
    }

    fn new(prefix: &Path, desc: &JobDesc, max_size: usize) -> Result<Trace, Box<dyn Error>> {
        let path = Trace::name(prefix, desc);
        if path.exists() {
            return Err(ProxyErr::newboxed(format!(
                "Cannot create trace it already exists at {}",
                path.to_string_lossy(),
            )));
        }

        let state = TraceState::new(&path, desc, max_size)?;

        Ok(Trace {
            desc: desc.clone(),
            state: Mutex::new(state),
            done: RwLock::new(false),
        })
    }

    pub(crate) fn desc(&self) -> &JobDesc {
        &self.desc
    }

    pub(crate) fn path(&self) -> String {
        self.state
            .lock()
            .unwrap()
            .path
            .to_string_lossy()
            .to_string()
    }

    pub(crate) fn push(
        &self,
        profile: JobProfile,
        current_sampling: u64,
    ) -> Result<Option<u64>, Box<dyn Error>> {
        let done = self.done.read().unwrap();

        if *done {
            return Err(ProxyErr::newboxed("Job is done"));
        }

        let sampling = if self.state.lock().unwrap().push(profile.counters)? {
            Some(current_sampling * 2)
        } else {
            None
        };

        Ok(sampling)
    }
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct TraceInfo {
    pub desc: JobDesc,
    pub size: u64,
    pub lastwrite: u64,
}

#[derive(Serialize)]
pub(crate) struct TraceRead {
    info: TraceInfo,
    time_serie: Vec<(f64, CounterType)>,
}

impl TraceInfo {
    pub(crate) fn new(trace: &Trace) -> TraceInfo {
        let infos = trace.state.lock().unwrap();
        TraceInfo {
            desc: trace.desc.clone(),
            size: infos.size,
            lastwrite: infos.lastwrite as u64,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
struct FtioModelTopFreq {
    #[serde(default)]
    freq: Vec<f64>,
    #[serde(default)]
    conf: Vec<f64>,
    #[serde(default)]
    amp: Vec<f64>,
    #[serde(default)]
    phi: Vec<f64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct FtioModel {
    #[serde(default)]
    metric: String,
    #[serde(default)]
    dominant_freq: Vec<f64>,
    #[serde(default)]
    conf: Vec<f64>,
    #[serde(default)]
    amp: Vec<f64>,
    #[serde(default)]
    phi: Vec<f64>,
    #[serde(default)]
    t_start: f64,
    #[serde(default)]
    t_end: f64,
    #[serde(default)]
    total_bytes: usize,
    #[serde(default)]
    ranks: usize,
    #[serde(default)]
    freq: f64,
    #[serde(default, rename = "top_freqs", alias = "top_freq")]
    top_freqs: FtioModelTopFreq,
    #[serde(default)]
    n_samples: usize,
    #[serde(default)]
    wave_names: Vec<String>,
}

#[derive(Serialize, Clone)]
pub struct FtioModelStorage {
    models: HashMap<String, FtioModel>,
}

impl FtioModelStorage {
    fn new() -> FtioModelStorage {
        FtioModelStorage {
            models: HashMap::new(),
        }
    }
}

pub(crate) struct TraceView {
    prefix: PathBuf,
    traces: RwLock<HashMap<String, Arc<Trace>>>,
    freq_models: RwLock<HashMap<String, FtioModelStorage>>,
    // jobid → (metrics processed so far, total metrics)
    ftio_progress: RwLock<HashMap<String, (usize, usize)>>,
}

impl TraceView {
    pub fn get_job_freq_model(&self, jobid: String) -> Option<FtioModelStorage> {
        let mut models: Option<FtioModelStorage> = None;

        if let Ok(freq_mods) = self.freq_models.read() {
            if let Some(job_metrics) = freq_mods.get(&jobid) {
                models = Some(job_metrics.clone());
            }
        }

        models
    }

    pub fn get_metric_freq_model(&self, jobid: String, metric: String) -> Option<FtioModel> {
        let mut metric_model: Option<FtioModel> = None;

        if let Some(job_models) = self.get_job_freq_model(jobid) {
            if let Some(model) = job_models.models.get(&metric) {
                metric_model = Some(model.clone());
            }
        }

        metric_model
    }

    pub fn get_trace_sizes(&self, jobid: &String) -> Option<(u64, usize)> {
        if let Some(trace) = self.traces.read().unwrap().get(jobid) {
            let state = trace.state.lock().unwrap();
            Some((state.size, state.max_size))
        } else {
            None
        }
    }

    fn load_existing_traces(
        prefix: &PathBuf,
    ) -> Result<HashMap<String, Arc<Trace>>, Box<dyn Error>> {
        let mut ret: HashMap<String, Arc<Trace>> = HashMap::new();

        let files = list_files_with_ext_in(prefix, "trace")?;

        for f in files.iter() {
            match Trace::new_from_file(f) {
                Ok(t) => {
                    ret.insert(t.desc.jobid.to_string(), Arc::new(t));
                }
                Err(e) => {
                    log::error!("Failed to load trace from {} : {}", f, e);
                }
            }
        }

        Ok(ret)
    }

    pub(crate) fn list(&self) -> Vec<TraceInfo> {
        self.traces
            .read()
            .unwrap()
            .values()
            .map(|v| TraceInfo::new(v))
            .collect()
    }

    pub(crate) fn clear(&self, desc: &JobDesc) -> Result<(), Box<dyn Error>> {
        let path = Trace::name(&self.prefix, desc);
        if path.is_file() {
            log::info!("Removing stale trace file {}", path.to_string_lossy());
            remove_file(path)?;
        }

        if let Ok(tr) = self.traces.write().as_mut() {
            if tr.contains_key(&desc.jobid) {
                tr.remove(&desc.jobid);
            }
        }

        Ok(())
    }

    #[allow(unused)]
    pub(crate) fn infos(&self, jobid: &String) -> Result<TraceInfo, ProxyErr> {
        let trace = self.read(jobid, None)?;
        Ok(trace.info)
    }

    pub(crate) fn metrics(&self, jobid: &String) -> Result<Vec<String>, ProxyErr> {
        let mut metrics = if let Some(tr) = self.traces.read().unwrap().get(jobid) {
            tr.state.lock().unwrap().metrics()?
        } else {
            return Err(ProxyErr::new("No such jobid"));
        };

        /* Advertise a virtual dewrapped-bandwidth metric per size/time pair */
        let virtuals: Vec<String> = metrics
            .iter()
            .filter(|m| m.contains("___size___"))
            .filter(|m| {
                let tname = m.replace("___size___", "___time___");
                metrics.iter().any(|x| *x == tname)
            })
            .map(|m| m.replace("___size___", DEWRAP_SEGMENT))
            .collect();
        metrics.extend(virtuals);

        Ok(metrics)
    }

    #[allow(unused)]
    pub(crate) fn full_read(&self, jobid: &String) -> Result<TraceData, ProxyErr> {
        let ht = self.traces.read().unwrap();

        if let Some(trace) = ht.get(jobid) {
            if let Ok(mut locked_trace) = trace.state.lock() {
                locked_trace.load()?;
                return Ok(locked_trace.trace_data.clone());
            } else {
                unreachable!("Failed to acquire trace lock");
            }
        }

        Err(ProxyErr::new(format!("No such trace with jobid {}", jobid)))
    }

    pub(crate) fn read(
        &self,
        jobid: &String,
        metric_name: Option<String>,
    ) -> Result<TraceRead, ProxyErr> {
        let ht = self.traces.read().unwrap();

        if let Some(trace) = ht.get(jobid) {
            let time_serie = if let Ok(mut locked_trace) = trace.state.lock() {
                /* If we are here we need to read */
                locked_trace.load()?;

                let time_serie = if let Some(metric_name) = metric_name {
                    let time_serie = if let Some(metric) =
                        locked_trace.trace_data.counters.get(&metric_name)
                    {
                        let data =
                            if let Some(data) = locked_trace.trace_data.series.get(&metric.id) {
                                data
                            } else {
                                return Err(ProxyErr::new(format!(
                                    "Failed to retrieve metric data {}",
                                    metric_name
                                )));
                            };
                        data.clone()
                    } else {
                        return Err(ProxyErr::new(format!("No such metric {}", metric_name)));
                    };
                    time_serie
                } else {
                    let empty: Vec<(f64, CounterType)> = Vec::new();
                    empty
                };

                time_serie
            } else {
                unreachable!();
            };

            return Ok(TraceRead {
                info: TraceInfo::new(trace),
                time_serie,
            });
        }

        Err(ProxyErr::new(format!("No such trace id {}", jobid)))
    }

    pub(crate) fn to_time_serie(time_serie: &[(f64, CounterType)]) -> Vec<(f64, f64)> {
        let mut ret: Vec<(f64, f64)> = Vec::new();

        for (ts, c) in time_serie.iter() {
            match c {
                CounterType::Counter { ts: cnt_ts, value } => ret.push((*ts, *value)),
                CounterType::Gauge {
                    min: _,
                    max: _,
                    hits: _,
                    total: _,
                } => ret.push((*ts, c.value())),
            }
        }

        ret
    }

    #[allow(unused)]
    pub(crate) fn plot(&self, jobid: &String, filter: String) -> Result<Vec<(f64, f64)>, ProxyErr> {
        if filter.contains(DEWRAP_SEGMENT) {
            let size = TraceView::to_time_serie(
                &self
                    .read(jobid, Some(filter.replace(DEWRAP_SEGMENT, "___size___")))?
                    .time_serie,
            );
            let time = TraceView::to_time_serie(
                &self
                    .read(jobid, Some(filter.replace(DEWRAP_SEGMENT, "___time___")))?
                    .time_serie,
            );
            /* Prefer the job's own rank count (exact, follows malleability);
             * fall back to the node-wide gauge */
            let ranks = self
                .read(jobid, Some("job_mpi_ranks".to_string()))
                .or_else(|_| self.read(jobid, Some("proxy_mpi_ranks".to_string())))
                .ok()
                .map(|r| TraceView::to_time_serie(&r.time_serie));
            /* Call count: narrows the divisor to the ranks that completed
             * calls in each sample (absent for counters without hits) */
            let hits = self
                .read(jobid, Some(filter.replace(DEWRAP_SEGMENT, "___hits___")))
                .ok()
                .map(|r| TraceView::to_time_serie(&r.time_serie));
            return Ok(dewrap_bandwidth(&size, &time, ranks.as_deref(), hits.as_deref()));
        }
        let trace = self.read(jobid, Some(filter))?;
        let ret = TraceView::to_time_serie(&trace.time_serie);
        Ok(ret)
    }

    pub(crate) fn get(
        &self,
        jobdesc: &JobDesc,
        max_size: usize,
    ) -> Result<Arc<Trace>, Box<dyn Error>> {
        let mut ht = self.traces.write().unwrap();

        let trace = match ht.get(&jobdesc.jobid) {
            Some(v) => v.clone(),
            None => {
                let trace = Trace::new(&self.prefix, jobdesc, max_size)?;
                let ret = Arc::new(trace);
                ht.insert(jobdesc.jobid.to_string(), ret.clone());
                ret
            }
        };

        Ok(trace)
    }

    pub(crate) fn export(&self, jobid: &String) -> Result<TraceExport, Box<dyn Error>> {
        TraceExport::new(self.infos(jobid)?, self)
    }

    pub(crate) fn generate_ftio_model(
        &self,
        jobid: &String,
        ftio_client: Arc<FtioClient>,
    ) -> Result<(), Box<dyn Error>> {
        let export = self.export(jobid)?;
        let total = export.metrics.len();

        if let Ok(mut p) = self.ftio_progress.write() {
            p.insert(jobid.clone(), (0, total));
        }

        let result = match ftio_client.send_receive(export) {
            Ok(ftio_result) => match rmp_serde::from_slice::<Vec<FtioModel>>(&ftio_result) {
                Ok(models) => {
                    if let Ok(job_model_ht) = self.freq_models.write().as_mut() {
                        let job_storage = job_model_ht
                            .entry(jobid.to_string())
                            .or_insert(FtioModelStorage::new());
                        for m in models {
                            log::debug!("FTIO Model for {}: {:?}", m.metric, m);
                            job_storage.models.insert(m.metric.to_string(), m);
                        }
                    }
                    true
                }
                Err(e) => {
                    log::error!("Failed to parse FTIO output: {}", e);
                    false
                }
            },
            Err(e) => {
                log::error!("ZMQ error: {}", e);
                false
            }
        };

        if let Ok(mut p) = self.ftio_progress.write() {
            p.insert(jobid.clone(), (total, total));
        }

        if !result {
            self.generate_fallback_ftio_model(jobid)?;
        }

        Ok(())
    }

    pub(crate) fn generate_ftio_model_for_metric(
        &self,
        jobid: &String,
        metric: &String,
        ftio_client: Arc<FtioClient>,
    ) -> Result<(), Box<dyn Error>> {
        let mut export = self.export(jobid)?;
        if metric.contains(DEWRAP_SEGMENT) {
            /* Virtual metric: FTIO reconstructs it (--dewrap) from the
             * size/time pair and the rank count */
            let sname = metric.replace(DEWRAP_SEGMENT, "___size___");
            let tname = metric.replace(DEWRAP_SEGMENT, "___time___");
            export
                .metrics
                .retain(|k, _| *k == sname || *k == tname || k == "proxy_mpi_ranks");
        } else {
            export.metrics.retain(|k, _| k == metric);
        }

        if export.metrics.is_empty() {
            return Err(format!("Metric '{}' not found in job '{}'", metric, jobid).into());
        }

        if let Ok(ftio_result) = ftio_client.send_receive(export) {
            match rmp_serde::from_slice::<Vec<FtioModel>>(&ftio_result) {
                Ok(models) => {
                    if let Ok(job_model_ht) = self.freq_models.write().as_mut() {
                        let job_storage = job_model_ht
                            .entry(jobid.to_string())
                            .or_insert(FtioModelStorage::new());
                        for m in models {
                            job_storage.models.insert(m.metric.to_string(), m);
                        }
                    }
                }
                Err(e) => {
                    log::error!(
                        "Failed to parse FTIO output for metric {}: {}",
                        metric,
                        e
                    );
                }
            }
            return Ok(());
        }

        Err(format!("ZMQ FTIO unavailable for metric '{}'", metric).into())
    }

    fn generate_fallback_ftio_model(&self, jobid: &String) -> Result<(), Box<dyn Error>> {
        which::which("admire_proxy_invoke_ftio")?;

        let export = self.export(jobid)?;

        let mut cmd = Command::new("admire_proxy_invoke_ftio")
            .arg("-n")
            .arg("10")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;

        let mut child_stdin = cmd.stdin.take().unwrap();

        child_stdin
            .write_all(serde_json::to_string(&export)?.as_bytes())
            .unwrap();
        drop(child_stdin);

        let output = cmd.wait_with_output()?;

        let output_str = String::from_utf8_lossy(&output.stdout);
        // admire_proxy_invoke_ftio can print progress/diagnostic lines to stdout
        // before its result (e.g. "With Arguments: ['--freq', ...]", which itself
        // contains a '['), and data_to_json() always ends with a single
        // print(json.dumps(...)) call. Searching for the first '[' in the whole
        // output can therefore match inside that diagnostic text and hand
        // serde_json a non-JSON prefix. Prefer the last line that actually starts
        // with '[' — the real result is always exactly one such line.
        let candidate = output_str
            .lines()
            .rev()
            .find(|line| line.trim_start().starts_with('['))
            .unwrap_or(&output_str);
        let json_start = candidate
            .find('[')
            .ok_or("JSON array not found in FTIO output")?;
        let json_part = &candidate[json_start..];

        if output.status.success() {
            match serde_json::from_slice::<Vec<FtioModel>>(json_part.as_bytes()) {
                Ok(models) => {
                    if let Ok(job_model_ht) = self.freq_models.write().as_mut() {
                        let job_storage = job_model_ht
                            .entry(jobid.to_string())
                            .or_insert(FtioModelStorage::new());

                        for m in models {
                            log::debug!("FTIO Model for {}: {:?}", m.metric, m);

                            job_storage.models.insert(m.metric.to_string(), m);
                        }
                    }
                }

                Err(e) => {
                    log::error!("Failed to parse FTIO output: {}", e);
                }
            }

            return Ok(());
        }

        Err(ProxyErr::newboxed(format!(
            "FTIO command failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )))
    }

    pub(crate) fn done(&self, job: &JobDesc) -> Result<(), Box<dyn Error>> {
        if let Some(j) = self.traces.write().unwrap().get_mut(&job.jobid) {
            *j.done.write().unwrap() = true;
        }

        //self.traces.write().unwrap().remove(&job.jobid);
        Ok(())
    }

    pub(crate) fn new(prefix: &PathBuf) -> Result<TraceView, Box<dyn Error>> {
        let prefix = check_prefix_dir(prefix, "traces")?;
        let traces = RwLock::new(Self::load_existing_traces(&prefix)?);
        let freq_models = RwLock::new(HashMap::new());
        let ftio_progress = RwLock::new(HashMap::new());
        Ok(TraceView {
            prefix,
            traces,
            freq_models,
            ftio_progress,
        })
    }

    pub fn get_ftio_progress(&self, jobid: &str) -> (usize, usize) {
        self.ftio_progress
            .read()
            .ok()
            .and_then(|m| m.get(jobid).copied())
            .unwrap_or((0, 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn tmp_path(name: &str) -> PathBuf {
        env::temp_dir().join(format!("proxy_v2_test_{name}_{}.bin", std::process::id()))
    }

    // ── offset_of_last_frame_start ───────────────────────────────────────────

    #[test]
    fn empty_trace_file_returns_err_not_panic() {
        let path = tmp_path("empty");
        // Create an empty file
        File::create(&path).expect("create");
        let mut fd = File::open(&path).expect("open");
        let result = TraceState::offset_of_last_frame_start(&mut fd);
        let _ = remove_file(&path);
        assert!(result.is_err(), "empty file must return Err, not panic");
    }

    #[test]
    fn truncated_trace_file_returns_err_not_panic() {
        let path = tmp_path("truncated");
        // Write only 3 bytes — not enough for the 8-byte length prefix
        std::fs::write(&path, b"abc").expect("write");
        let mut fd = File::open(&path).expect("open");
        let result = TraceState::offset_of_last_frame_start(&mut fd);
        let _ = remove_file(&path);
        assert!(result.is_err(), "truncated file must return Err, not panic");
    }

    // ── TraceState write + read round-trip ───────────────────────────────────

    fn make_job_desc() -> JobDesc {
        JobDesc {
            jobid: "test-job".to_string(),
            command: "test".to_string(),
            size: 1,
            nodelist: String::new(),
            partition: String::new(),
            cluster: String::new(),
            run_dir: String::new(),
            start_time: 0,
            end_time: 0,
        }
    }

    #[test]
    fn single_frame_trace_has_offset_zero() {
        // Use TraceState::new to ensure the file is written with the correct
        // append-mode layout that offset_of_last_frame_start expects.
        let path = tmp_path("single_frame");
        let job = make_job_desc();
        {
            let _state = TraceState::new(&path, &job, 32 * 1024 * 1024).expect("new");
        }
        assert!(flush_trace_writer(Duration::from_secs(5)));
        let mut fd = File::open(&path).expect("open");
        let off = TraceState::offset_of_last_frame_start(&mut fd).expect("offset");
        let _ = remove_file(&path);
        assert_eq!(off, 0, "single-frame file must report offset 0");
    }

    #[test]
    fn new_trace_state_creates_valid_file() {
        let path = tmp_path("state_new");
        let job = make_job_desc();
        {
            let _state = TraceState::new(&path, &job, 32 * 1024 * 1024)
                .expect("TraceState::new");
            assert!(flush_trace_writer(Duration::from_secs(5)));
            // file must exist and be non-empty
            assert!(path.exists(), "trace file must exist after new()");
            assert!(
                std::fs::metadata(&path).expect("meta").len() > 0,
                "trace file must be non-empty"
            );
        }
        // offset_of_last_frame_start must not panic or error on a valid file
        let mut fd = File::open(&path).expect("open");
        let result = TraceState::offset_of_last_frame_start(&mut fd);
        let _ = remove_file(&path);
        assert!(
            result.is_ok(),
            "valid trace file must yield Ok offset: {result:?}"
        );
    }

    #[test]
    fn queued_writes_and_fold_match_memory() {
        let path = tmp_path("queued");
        let job = make_job_desc();
        /* Small cap so that some pushes fold the trace */
        let mut state = TraceState::new(&path, &job, 2048).expect("new");
        let mut folds = 0;
        for i in 0..200 {
            let c = CounterSnapshot {
                name: "c".to_string(),
                doc: String::new(),
                ctype: CounterType::Counter { ts: 0, value: i as f64 },
            };
            if state.push(vec![c]).expect("push") {
                folds += 1;
            }
        }
        assert!(flush_trace_writer(Duration::from_secs(5)));
        let on_disk = state.read_all().expect("read_all");
        let len = std::fs::metadata(&path).expect("meta").len();
        let _ = remove_file(&path);
        assert!(folds > 0, "the cap must have folded the trace");
        assert_eq!(len, state.size, "tracked size must match the file");
        /* desc + in-memory frames (metadata and counters) */
        assert_eq!(on_disk.len(), 1 + state.trace_data.frames.len());
    }

    // ── dewrap_bandwidth ─────────────────────────────────────────────────────

    /// Start of the reconstructed burst (first point with a non-zero rate)
    /// and its integral (bytes).
    fn burst(out: &[(f64, f64)]) -> (f64, f64) {
        let start = out.iter().find(|p| p.1 > 0.0).expect("burst").0;
        let bytes = out.windows(2).map(|w| w[0].1 * (w[1].0 - w[0].0)).sum();
        (start, bytes)
    }

    /// 1 s samples; 4 ranks; between t=10 and t=11 calls complete whose
    /// summed in-call time is `dt` and count is `calls`.
    fn sample(dt: f64, calls: f64) -> (Vec<(f64, f64)>, Vec<(f64, f64)>, Vec<(f64, f64)>) {
        let ts: Vec<f64> = (0..=12).map(|t| t as f64).collect();
        let at = |v: f64| ts.iter().map(|&t| (t, if t >= 11.0 { v } else { 0.0 })).collect();
        (at(400.0), at(dt), at(calls))
    }

    #[test]
    fn fold_keeps_the_later_sample_time_and_value() {
        let frame = |ts: f64, v: f64| TraceFrame::Counters {
            ts,
            counters: vec![TraceCounter { id: 0, value: CounterType::Counter { ts: 0, value: v } }],
        };
        match frame(1.0, 10.0).sum(&frame(2.0, 30.0)).unwrap() {
            TraceFrame::Counters { ts, counters } => {
                assert_eq!(ts, 2.0);
                assert!(matches!(counters[0].value, CounterType::Counter { value, .. } if value == 30.0));
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn dewrap_one_slow_rank_spans_its_own_call() {
        /* Only 1 of 4 ranks completes, after a 4 s call */
        let (size, time, hits) = sample(4.0, 1.0);
        let ranks: Vec<(f64, f64)> = (0..=12).map(|t| (t as f64, 4.0)).collect();
        let (start_n, bytes_n) = burst(&dewrap_bandwidth(&size, &time, Some(&ranks), None));
        let (start_h, bytes_h) =
            burst(&dewrap_bandwidth(&size, &time, Some(&ranks), Some(&hits)));
        assert_eq!(start_n, 10.0, "rank divisor alone spreads 4 s / 4 = 1 s");
        assert_eq!(start_h, 7.0, "with the call count the span is the call's 4 s");
        assert!((bytes_n - 400.0).abs() < 1e-9 && (bytes_h - 400.0).abs() < 1e-9);
    }

    #[test]
    fn dewrap_hits_keep_rank_divisor_for_sync_and_multi_call_ranks() {
        let ranks: Vec<(f64, f64)> = (0..=12).map(|t| (t as f64, 4.0)).collect();
        /* 4 synchronous 2 s calls, and 4 ranks x 9 calls of 2 s in total */
        for calls in [4.0, 36.0] {
            let (size, time, hits) = sample(8.0, calls);
            let plain = dewrap_bandwidth(&size, &time, Some(&ranks), None);
            let with = dewrap_bandwidth(&size, &time, Some(&ranks), Some(&hits));
            assert_eq!(plain, with, "calls={calls}");
            assert_eq!(burst(&with).0, 9.0);
        }
    }
}

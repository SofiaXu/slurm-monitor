use std::collections::BTreeMap;
use std::env;
use std::process::{Output, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep_until, timeout};

pub const DEFAULT_INTERVAL: u32 = 10;
pub const MIN_INTERVAL: u32 = 5;
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

// Keep the job name last so that field separators inside it are preserved.
const JOB_FORMAT: &str = "%i\x1f%T\x1f%P\x1f%M\x1f%l\x1f%C\x1f%D\x1f%R\x1f%j\x1e";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub allocated: Option<u64>,
    pub capacity: Option<u64>,
}

impl Usage {
    pub fn ratio(self) -> Option<f64> {
        let allocated = self.allocated?;
        let capacity = self.capacity?;
        (capacity > 0).then(|| allocated as f64 / capacity as f64)
    }
}

#[derive(Debug)]
pub struct Node {
    pub name: String,
    pub state: String,
    pub partitions: String,
    pub cpu: Usage,
    pub memory: Usage,
    pub gpu: Usage,
}

#[derive(Debug)]
pub struct Job {
    pub id: String,
    pub name: String,
    pub state: String,
    pub partition: String,
    pub elapsed: String,
    pub time_limit: String,
    pub cpus: String,
    pub nodes: String,
    pub node_or_reason: String,
}

pub enum Update {
    Nodes(Result<Vec<Node>, String>),
    Jobs(Result<Vec<Job>, String>),
}

// A missing interval tells the sampler and its child processes to shut down.
pub type RefreshSettings = watch::Receiver<Option<u32>>;

pub async fn current_user(settings: RefreshSettings) -> Result<String, String> {
    let output = read_command(Command::new("id").arg("-un"), settings).await?;
    let user = output.trim();
    if user.is_empty() {
        return Err("id -un returned no login name".into());
    }
    Ok(user.to_owned())
}

pub async fn sample(
    user: String,
    mut settings: RefreshSettings,
    updates: mpsc::UnboundedSender<Update>,
) {
    let mut last_start = None;
    while wait_for_next_sample(&mut settings, last_start).await {
        last_start = Some(Instant::now());
        let nodes = async {
            let result = read_command(
                slurm_command("scontrol").args(["--local", "-o", "-d", "show", "node"]),
                settings.clone(),
            )
            .await
            .and_then(|output| parse_nodes(&output));
            let _ = updates.send(Update::Nodes(result));
        };
        let jobs = async {
            let result = read_command(
                slurm_command("squeue").args([
                    "--local",
                    "--noheader",
                    "--user",
                    &user,
                    "--states=PENDING,CONFIGURING,RUNNING,COMPLETING,SUSPENDED",
                    "--format",
                    JOB_FORMAT,
                ]),
                settings.clone(),
            )
            .await
            .and_then(|output| parse_jobs(&output));
            let _ = updates.send(Update::Jobs(result));
        };
        tokio::join!(nodes, jobs);
    }
}

async fn wait_for_next_sample(settings: &mut RefreshSettings, last_start: Option<Instant>) -> bool {
    loop {
        let Some(seconds) = *settings.borrow_and_update() else {
            return false;
        };
        let Some(last_start) = last_start else {
            return true;
        };
        tokio::select! {
            biased;
            change = settings.changed() => {
                if change.is_err() {
                    return false;
                }
            }
            _ = sleep_until(last_start + Duration::from_secs(seconds.into())) => return true,
        }
    }
}

fn slurm_command(program: &str) -> Command {
    let mut command = Command::new(program);
    for (key, _) in env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("SQUEUE_") || name.starts_with("SCONTROL_") || name == "SLURM_CLUSTERS"
        {
            command.env_remove(key);
        }
    }
    command
}

async fn read_command(
    command: &mut Command,
    mut settings: RefreshSettings,
) -> Result<String, String> {
    let program = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    let mut child = command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("Could not start {program}: {error}"))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");

    let collect = async {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let (status, _, _) = tokio::try_join!(
            child.wait(),
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err),
        )?;
        Ok::<_, std::io::Error>(Output {
            status,
            stdout: out,
            stderr: err,
        })
    };
    let output = tokio::select! {
        _ = settings.wait_for(Option::is_none) => Err(format!("{program} query cancelled")),
        result = timeout(QUERY_TIMEOUT, collect) => match result {
            Ok(result) => result.map_err(|error| format!("Could not read {program}: {error}")),
            Err(_) => Err(format!("{program} timed out after {}s", QUERY_TIMEOUT.as_secs())),
        },
    };
    let output = match output {
        Ok(output) => output,
        Err(error) => {
            let _ = child.kill().await;
            return Err(error);
        }
    };

    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let message = if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    let message = clean_text(String::from_utf8_lossy(message).trim());
    if message.is_empty() {
        Err(format!("{program}: {}", output.status))
    } else {
        Err(format!("{program}: {message}"))
    }
}

fn parse_nodes(output: &str) -> Result<Vec<Node>, String> {
    let output = output.trim();
    if output.is_empty() || output == "No nodes in the system" {
        return Ok(Vec::new());
    }

    let mut nodes = BTreeMap::new();
    for (index, line) in output.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, _)) = line
            .strip_prefix("NodeName=")
            .and_then(|line| line.split_once(' '))
        else {
            return Err(format!(
                "Unexpected scontrol node record on line {}",
                index + 1
            ));
        };
        if name.is_empty() {
            return Err(format!("Missing Slurm node name on line {}", index + 1));
        }
        nodes.entry(name).or_insert_with(|| parse_node(name, line));
    }
    Ok(nodes.into_values().collect())
}

fn parse_node(name: &str, line: &str) -> Node {
    let field = |key| {
        line.split_ascii_whitespace()
            .take_while(|word| !word.starts_with("Reason="))
            .filter_map(|word| word.split_once('='))
            .find_map(|(name, value)| (name == key).then_some(value))
    };
    let number = |key| field(key).and_then(|value| value.parse::<u64>().ok());
    let memory_reserved = match field("MemSpecLimit") {
        Some(value) => value.parse::<u64>().ok(),
        None => Some(0),
    };
    let memory_capacity = number("RealMemory")
        .zip(memory_reserved)
        .and_then(|(total, reserved)| total.checked_sub(reserved));
    let gpu_capacity = field("Gres").and_then(gpu_count);
    let gpu_allocated = field("GresUsed")
        .and_then(gpu_count)
        .or_else(|| (gpu_capacity == Some(0)).then_some(0));

    Node {
        name: clean_text(name),
        state: clean_text(field("State").unwrap_or("UNKNOWN")),
        partitions: clean_text(field("Partitions").unwrap_or("—")),
        cpu: Usage {
            allocated: number("CPUAlloc"),
            capacity: number("CPUEfctv").or_else(|| number("CPUTot")),
        },
        memory: Usage {
            allocated: number("AllocMem"),
            capacity: memory_capacity,
        },
        gpu: Usage {
            allocated: gpu_allocated,
            capacity: gpu_capacity,
        },
    }
}

fn gpu_count(gres: &str) -> Option<u64> {
    if gres == "(null)" || gres.is_empty() {
        return Some(0);
    }
    if gres == "N/A" {
        return None;
    }

    // Socket and index lists can contain commas inside a single GRES entry.
    let mut total = 0u64;
    let mut depth = 0usize;
    let mut start = 0;
    for (index, byte) in gres.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => depth = depth.checked_sub(1)?,
            b',' if depth == 0 => {
                total = total.checked_add(gpu_entry_count(&gres[start..index])?)?;
                start = index + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    total.checked_add(gpu_entry_count(&gres[start..])?)
}

fn gpu_entry_count(entry: &str) -> Option<u64> {
    let spec = entry.split('(').next()?.trim();
    if spec.split(':').next() == Some("gpu") {
        let (_, count) = spec.rsplit_once(':')?;
        count.parse().ok()
    } else {
        Some(0)
    }
}

fn parse_jobs(output: &str) -> Result<Vec<Job>, String> {
    if output.trim().is_empty() {
        return Ok(Vec::new());
    }
    let records = output
        .trim_end_matches(['\n', '\r'])
        .strip_suffix('\x1e')
        .ok_or("Unexpected squeue output without a complete job record")?;
    records
        .split('\x1e')
        .enumerate()
        .map(|(index, record)| {
            let fields: Vec<_> = record
                .trim_start_matches(['\n', '\r'])
                .splitn(9, '\x1f')
                .collect();
            let [
                id,
                state,
                partition,
                elapsed,
                time_limit,
                cpus,
                nodes,
                node_or_reason,
                name,
            ] = fields.as_slice()
            else {
                return Err(format!("Unexpected squeue fields in record {}", index + 1));
            };
            if id.is_empty() || state.is_empty() {
                return Err(format!(
                    "Missing squeue job ID or state in record {}",
                    index + 1
                ));
            }

            Ok(Job {
                id: clean_text(id),
                name: clean_text(name),
                state: clean_text(state),
                partition: clean_text(partition),
                elapsed: clean_text(elapsed),
                time_limit: clean_text(time_limit),
                cpus: clean_text(cpus),
                nodes: clean_text(nodes),
                node_or_reason: clean_text(node_or_reason),
            })
        })
        .collect()
}

fn clean_text(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_node_capacity_and_counts_typed_gpu_gres() {
        let nodes = parse_nodes(concat!(
            "NodeName=gpu01 CPUAlloc=7 CPUEfctv=14 CPUTot=16 ",
            "Gres=gpu:a100:4(S:0,1),shard:a100:24,gpu:v100:3(S:2) ",
            "GresUsed=gpu:a100:2(IDX:0,3),shard:a100:8(-/5,5/5,3/5),gpu:v100:1(IDX:4) ",
            "RealMemory=8192 AllocMem=1024 MemSpecLimit=256 State=MIXED+DRAIN Partitions=one,two ",
            "Reason=scheduled maintenance CPUAlloc=1\n",
            "NodeName=cpu01 CPUAlloc=0 CPUTot=32 Gres=(null) RealMemory=4096 State=IDLE\n",
            "NodeName=gpu01 CPUAlloc=7 CPUEfctv=14 CPUTot=16\n",
        ))
        .unwrap();

        assert_eq!(nodes.len(), 2);
        let cpu = &nodes[0];
        assert_eq!(cpu.name, "cpu01");
        assert_eq!(cpu.cpu.capacity, Some(32));
        assert_eq!(cpu.memory.allocated, None);
        assert_eq!(cpu.gpu.allocated, Some(0));
        assert_eq!(cpu.gpu.capacity, Some(0));
        let gpu = &nodes[1];
        assert_eq!(gpu.state, "MIXED+DRAIN");
        assert_eq!(gpu.partitions, "one,two");
        assert_eq!(gpu.cpu.ratio(), Some(0.5));
        assert_eq!(gpu.memory.capacity, Some(7936));
        assert_eq!(gpu.memory.allocated, Some(1024));
        assert_eq!(gpu.gpu.allocated, Some(3));
        assert_eq!(gpu.gpu.capacity, Some(7));
    }

    #[test]
    fn distinguishes_empty_nodes_and_unreported_gpu_usage_from_parse_errors() {
        assert!(parse_nodes("No nodes in the system\n").unwrap().is_empty());
        assert!(parse_nodes("unexpected").is_err());
        let nodes = parse_nodes("NodeName=gpu01 Gres=gpu:3 State=DOWN\n").unwrap();
        assert_eq!(nodes[0].gpu.allocated, None);
        assert_eq!(nodes[0].gpu.capacity, Some(3));
        assert_eq!(gpu_count("gpu:bad-count(IDX:2)"), None);
    }

    #[test]
    fn parses_array_jobs_and_names_with_whitespace() {
        let jobs = parse_jobs(concat!(
            "21_[1-4]\x1fPENDING\x1fcompute\x1f0:00\x1f1:00\x1f2\x1f1\x1f",
            "(Resources)\x1ftrain α\x1fphase\n2\x1e\n",
            "34\x1fRUNNING\x1fcompute\x1f1:02\x1f3:00\x1f4\x1f2\x1f",
            "node[1-2]\x1freduce\x1e\n",
        ))
        .unwrap();
        assert_eq!(jobs[0].id, "21_[1-4]");
        assert_eq!(jobs[0].node_or_reason, "(Resources)");
        assert_eq!(jobs[0].name, "train α phase 2");
        assert_eq!(jobs[1].node_or_reason, "node[1-2]");
        assert_eq!(jobs[1].cpus, "4");
        assert!(parse_jobs("").unwrap().is_empty());
        assert!(parse_jobs("malformed\x1e\n").is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn interval_change_reschedules_from_the_last_start() {
        let (control, mut settings) = watch::channel(Some(DEFAULT_INTERVAL));
        assert!(wait_for_next_sample(&mut settings, None).await);
        let started = Instant::now();
        let (sampled, _) =
            tokio::join!(wait_for_next_sample(&mut settings, Some(started)), async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                control.send(Some(MIN_INTERVAL)).unwrap();
            },);
        assert!(sampled);
        assert_eq!(started.elapsed(), Duration::from_secs(MIN_INTERVAL.into()));
        control.send(None).unwrap();
        assert!(!wait_for_next_sample(&mut settings, Some(started)).await);
    }
}

# Resource model: what a device offers, and the limits it enforces

Subsystem C of the [overview](overview.md). Nothing here is built yet;
this is M2's design. It is what turns a network of devices into a computer
environment.

## Two separate things

| | What | Who decides |
|---|---|---|
| **Advertised capacity** | What the device says it could give: cores, memory, GPU, storage, link, availability, power | Measured by the device |
| **Permitted use** | What a given device may actually use here, and how much | The owner sets limits; **the device itself enforces them** |

Advertised capacity is never permission to consume it. A device that
advertises 8 cores and a 5% CPU limit gives at most 5%, whatever any
requester or scheduler believes.

## The resource report

Each device publishes a report about itself, read-only, to devices it
trusts (and, for details beyond "online", that hold a grant to see them):

| Resource | Reported | Owner's limit (examples) |
|---|---|---|
| CPU | Cores, current load | Share of CPU for Relay work (default 5%), how many tasks at once (default 1) |
| Memory | Total, available, allocated to Relay work | Memory per task |
| GPU | Device, memory, supported APIs | Off by default; exclusive use when on |
| Storage | Free space where Relay keeps work and files | Space for work rooms and inputs; permitted operations |
| Network | Connection type, recent quality to the asker | Transfer limit per task, metered links off |
| Availability | Online, idle, busy, **online but not accepting work** | Schedule (e.g. only when idle, only at night) |
| Power | Battery or plugged in, thermal state | Not on battery, stop when hot |

The report is a statement about the recent past, as presence is: a device
shown as idle may have become busy a second ago. Requesters still ask,
and the device still decides.

Changes are published when they matter (availability flips, a limit
changes, thermal state rises), not as a stream of telemetry. On the wire
it extends the existing `Status` answer on `forge-relay/device/1`, or a
`resources` request on `forge-relay/work/1`; M2 picks one and writes it
down under `protocols/resources`.

## Enforcement, for real

"5% CPU" must be a budget the operating system enforces and Relay
measures, not a scheduler's preference.

- **Linux (first):** systemd delegates a cgroup v2 subtree to the
  `relay` service, which splits it in two: `daemon/`, where the daemon
  itself runs with no Relay work limit, and `work/`, the parent of all
  tasks. `work/`'s `cpu.max` and `memory.max` hold the device's **total**
  limits for Relay work, so tasks running together can never exceed
  them, and nothing the daemon needs counts against them. Each task runs as its
  own child process (a worker started by the daemon), in its own child
  cgroup inside that parent with its own `cpu.max`, `memory.max` and
  `pids.max`. Usage is read back from each task's `cpu.stat` and
  `memory.peak` and recorded with the task.
- **No task runs inside the daemon.** A task always gets its own process
  and memory domain, and every task cgroup is an ordinary domain child of
  `work/`, with no threaded subtrees. Each task cgroup sets
  `memory.oom.group`, so an out-of-memory kill takes one whole task.
  - A task at its own `memory.max` is first squeezed by reclaim (its
    cache can be dropped and it carries on); only if memory can't be
    reduced is it OOM-killed, alone.
  - When tasks together reach `work/`'s limit, the OOM kill stays inside
    `work/`: each kill takes one task (possibly not the one that grew
    last), and kills repeat while `work/` stays over its limit, so
    several tasks can fail. The daemon, outside that subtree, is never
    killed.
  - Either way each OOM-killed task is recorded **Failed** (out of memory)
    with its measured use, and the daemon goes on running the others and
    delivering results. With the default of one task at a time, the two
    cases are the same.

  Where cgroup v2 delegation isn't available, the device offers no
  compute.
- **Where the system can't enforce a limit, the resource isn't offered.**
  macOS has no hard CPU quota for a process tree (only priorities); until
  there is a real mechanism, a Mac contributes nothing that needs one and
  says why. The same rule as Workshop's tool workers: no weaker fallback.
- **iPhone:** never contributes compute. It reports its own status and
  manages the others.

The M2 acceptance test measures it: a CPU-bound test task on device B with
a 5% limit, sampled from `cpu.stat` over a minute, stays within the limit
(with a stated tolerance), and raising or lowering the limit while it runs
takes effect.

## Stopping

The owner of a contributing device can stop at any time, from that
device: **Stop now** (running work is cancelled and recorded as such) or
**Finish current** (no new work; the running task completes). This is
local and needs no other device's agreement (Workshop W0.5's withdraw,
PR #513).

## How it ties to the rest

- Grants (device model): seeing another device's resource details, and
  using any of them, are grants, off by default.
- Execution: a task declares its budget; the worker refuses a task whose
  budget exceeds what the requester is permitted, and enforces the
  smaller of the two.
- Persistence: limits, and the measured use of each task, are rows in
  `relay.db`.
- Observability: `relay status` shows the device's report and limits;
  `relay status <device>` shows another's, as permitted.

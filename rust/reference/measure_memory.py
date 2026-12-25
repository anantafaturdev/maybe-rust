"""Memory of an app's containers, at rest and at the highest point, while it does typical work.

Memory = the container's memory without file cache the system can take back, plus swap.
Usage: measure_memory.py [container ...]   (default: the reference app)
"""
import os
import subprocess
import sys
import threading
import time

STACK = os.environ.get("REFERENCE_STACK", "maybe-reference")
CONTAINERS = sys.argv[1:] or [f"{STACK}-{n}" for n in ("web", "worker", "db", "redis")]
MIB = 1024 * 1024


def run(*command):
    done = subprocess.run(command, capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"{' '.join(command)} failed:\n{done.stdout[-800:]}{done.stderr[-1500:]}")
    return done.stdout.strip()


def cgroup(name):
    return f"/sys/fs/cgroup/system.slice/docker-{run('docker', 'inspect', '-f', '{{.Id}}', name)}.scope"


GROUPS = {name: cgroup(name) for name in CONTAINERS}


def read(name):
    group = GROUPS[name]
    with open(f"{group}/memory.stat") as f:
        cache = next(int(line.split()[1]) for line in f if line.startswith("inactive_file "))
    total = 0
    for part in ("memory.current", "memory.swap.current"):
        with open(f"{group}/{part}") as f:
            total += int(f.read())
    return (total - cache) / MIB


class Sampler(threading.Thread):
    def __init__(self):
        super().__init__(daemon=True)
        self.reset()

    def reset(self):
        self.peak = {name: 0.0 for name in CONTAINERS}
        self.peak_total = 0.0

    def run(self):
        while True:
            now = {name: read(name) for name in CONTAINERS}
            for name, value in now.items():
                self.peak[name] = max(self.peak[name], value)
            self.peak_total = max(self.peak_total, sum(now.values()))
            time.sleep(0.2)


def wait_for_jobs():
    """Finished when nothing is queued, running or syncing, three checks in a row."""
    quiet, end = 0, time.time() + 1800
    while quiet < 3:
        if time.time() > end:
            sys.exit("jobs did not finish")
        busy = run("docker", "exec", f"{STACK}-db", "psql", "-XAt", "-U", "reference", "-d", "work", "-c",
                   "select count(*) from syncs where status in ('pending', 'syncing')")
        keys = run("docker", "exec", f"{STACK}-redis", "redis-cli", "-n", "1", "--raw", "eval",
                   "local n=0 for _,q in ipairs(redis.call('smembers','queues')) do n=n+redis.call('llen','queue:'..q) end "
                   "for _,p in ipairs(redis.call('smembers','processes')) do n=n+(tonumber(redis.call('hget',p,'busy')) or 0) end return n", "0")
        quiet = quiet + 1 if busy == "0" and keys == "0" else 0
        time.sleep(2)


def report(label, detail, seconds, peak, peak_total):
    rest = {name: read(name) for name in CONTAINERS}
    cells = "".join(f"{rest[n]:>7.0f} /{peak[n]:>5.0f}" for n in CONTAINERS)
    print(f"{label:<26}{cells}{sum(rest.values()):>8.0f} /{peak_total:>5.0f}   {seconds:>4.0f} s  {detail}", flush=True)


sampler = Sampler()
sampler.start()
print("MiB, afterwards / highest".ljust(26) + "".join(f"{n.split('-')[-1]:>14}" for n in CONTAINERS) + f"{'total':>15}")
time.sleep(15)
report("started, no requests yet", "", 15, sampler.peak, sampler.peak_total)

for label, step in (("every main page", "pages"), ("full sync", "sync"), ("CSV import", "import"), ("full export", "export")):
    sampler.reset()
    start = time.time()
    detail = run("./reference", "tools", "node", "/reference/workload.mjs", step)
    wait_for_jobs()
    seconds = time.time() - start
    peak, peak_total = dict(sampler.peak), sampler.peak_total
    time.sleep(10)
    report(label, detail, seconds, peak, peak_total)

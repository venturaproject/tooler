import { useEffect, useState } from "react";

type Playbook = {
  id: string;
  name: string;
  description?: string;
  task_count: number;
  modified_at?: string;
  valid: boolean;
  error?: string;
  file_name: string;
};

type Task = {
  name: string;
  action: string;
  tags: string[];
  include?: string;
  confirmed?: boolean;
  block?: Task[];
  rescue?: Task[];
  always?: Task[];
  parallel?: Task[];
};

type Parameter = {
  name: string;
  type: string;
  description?: string;
  required: boolean;
};

type Finding = { task: string; message: string; severity: "error" | "warning" | "recommendation" };
type RunRecord = {
  id: number;
  started_at: string;
  command: string;
  playbook?: string;
  outcome: "success" | "failed";
  duration_ms: number;
};

async function api<T>(path: string): Promise<T> {
  const token = sessionStorage.getItem("tooler-ui-token");
  const response = await fetch(path, {
    headers: token ? { Authorization: `Bearer ${token}` } : {},
  });
  if (response.status === 401) {
    sessionStorage.removeItem("tooler-ui-token");
    throw new Error("The local session expired. Restart `tooler web` and reopen its URL.");
  }
  if (!response.ok) {
    const body = await response.json().catch(() => ({}));
    throw new Error(body.error ?? `Request failed (${response.status})`);
  }
  return response.json();
}

export function App() {
  const [theme, setTheme] = useState<"dark" | "light">(
    () => (localStorage.getItem("tooler-ui-theme") === "light" ? "light" : "dark"),
  );
  const [playbooks, setPlaybooks] = useState<Playbook[]>([]);
  const [projectRoot, setProjectRoot] = useState("");
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<"all" | "valid" | "warnings">("all");
  const [selected, setSelected] = useState<string | null>(null);
  const [tasks, setTasks] = useState<Task[]>([]);
  const [parameters, setParameters] = useState<Parameter[]>([]);
  const [findings, setFindings] = useState<Finding[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [retryCount, setRetryCount] = useState(0);
  const [treeExpanded, setTreeExpanded] = useState(false);
  const [treeRevision, setTreeRevision] = useState(0);
  const [flowView, setFlowView] = useState(false);
  const [view, setView] = useState<"playbooks" | "history">("playbooks");

  useEffect(() => {
    api<{ project_root: string; playbooks: Playbook[] }>("/api/v1/playbooks")
      .then(({ playbooks: items, project_root }) => {
        setPlaybooks(items);
        setProjectRoot(project_root);
        if (items.length > 0) setSelected(items[0].id);
      })
      .catch((cause: Error) => setError(cause.message))
      .finally(() => setLoading(false));
  }, [retryCount]);

  useEffect(() => {
    if (!selected) return;
    if (!playbooks.find((playbook) => playbook.id === selected)?.valid) return;
    setFindings(null);
    setError(null);
    api<{ tasks: Task[]; parameters: Parameter[] }>(
      `/api/v1/playbooks/${encodeURIComponent(selected)}`,
    )
      .then(({ tasks: value, parameters: declared }) => {
        setTasks(value);
        setParameters(declared);
      })
      .catch((cause: Error) => setError(cause.message));
  }, [playbooks, selected]);

  async function lint() {
    if (!selected) return;
    setError(null);
    try {
      const result = await api<{ findings: Finding[] }>(
        `/api/v1/playbooks/${encodeURIComponent(selected)}/lint`,
      );
      setFindings(result.findings);
    } catch (cause) {
      setError((cause as Error).message);
    }
  }

  const current = playbooks.find((item) => item.id === selected);
  const taskAnchors = new Map<string, string>();
  function collectTaskAnchors(items: Task[], parent = "") {
    items.forEach((task, index) => {
      const id = parent ? `${parent}-${index + 1}` : `${index + 1}`;
      if (!taskAnchors.has(task.name)) taskAnchors.set(task.name, id);
      for (const branch of ["block", "rescue", "always", "parallel"] as const) {
        collectTaskAnchors(task[branch] ?? [], `${id}-${branch}`);
      }
    });
  }
  collectTaskAnchors(tasks);
  const sessionExpired = error?.toLowerCase().includes("session expired") ?? false;
  function toggleTheme() {
    const nextTheme = theme === "dark" ? "light" : "dark";
    setTheme(nextTheme);
    localStorage.setItem("tooler-ui-theme", nextTheme);
  }
  const normalizedQuery = query.trim().toLocaleLowerCase();
  const visiblePlaybooks = playbooks.filter((item) => {
    const matchesQuery = [item.name, item.id, item.description ?? ""]
      .some((value) => value.toLocaleLowerCase().includes(normalizedQuery));
    const matchesFilter =
      filter === "all" || (filter === "valid" ? item.valid : !item.valid);
    return matchesQuery && matchesFilter;
  });
  return (
    <div className="shell" data-theme={theme}>
      <aside className="sidebar">
        <a className="brand" href="/">
          tooler<span>{"{}"}</span>
        </a>
        <div className="primary-nav" aria-label="Console views">
          <button className={view === "playbooks" ? "active" : ""} onClick={() => setView("playbooks")}>▤ <span>Playbooks</span></button>
          <button className={view === "history" ? "active" : ""} onClick={() => setView("history")}>◷ <span>Run history</span></button>
        </div>
        {view === "playbooks" && <div className="side-label">PROJECT PLAYBOOKS</div>}
        {view === "playbooks" && !loading && playbooks.length > 0 && (
          <div className="explorer-controls">
            <label className="search-box">
              <span aria-hidden="true">⌕</span>
              <input
                type="search"
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder="Search playbooks"
                aria-label="Search playbooks"
              />
            </label>
            <div className="filter-tabs" aria-label="Filter playbooks">
              {(["all", "valid", "warnings"] as const).map((value) => (
                <button
                  key={value}
                  className={filter === value ? "selected" : ""}
                  onClick={() => setFilter(value)}
                  aria-pressed={filter === value}
                >
                  {value === "all" ? "All" : value === "valid" ? "Valid" : "Issues"}
                </button>
              ))}
            </div>
            <div className="list-count">{visiblePlaybooks.length} of {playbooks.length} playbooks</div>
          </div>
        )}
        {view === "playbooks" && loading && <div className="muted side-message">Loading playbooks…</div>}
        {view === "playbooks" && !loading && playbooks.length === 0 && (
          <div className="muted side-message">No playbooks found in ./playbooks</div>
        )}
        {view === "playbooks" && <nav aria-label="Project playbooks">
          {visiblePlaybooks.map((item) => (
            <button
              className={`nav-item ${item.id === selected ? "active" : ""}`}
              key={item.id}
              aria-current={item.id === selected ? "page" : undefined}
              title={item.error ?? item.description}
              onClick={() => { setError(null); setSelected(item.id); }}
            >
              <span className="nav-icon">▤</span>
              <span>{item.name}</span>
              {!item.valid && <span className="warning-dot" title="Invalid YAML">!</span>}
            </button>
          ))}
          {!loading && playbooks.length > 0 && visiblePlaybooks.length === 0 && (
            <div className="muted side-message">No playbooks match these filters.</div>
          )}
        </nav>}
        <div className="sidebar-foot">
          <span className="live-dot" />
          <span title={projectRoot}>Local project<strong>{projectRoot || "Loading project…"}</strong></span>
        </div>
      </aside>

      <main className="main">
        <header className="topbar">
          <div><span className="muted">Workspace</span><span className="crumb"> / </span>{view === "history" ? "Run history" : "Playbooks"}</div>
          <div className="topbar-actions">
            <button
              className="theme-toggle"
              onClick={toggleTheme}
              aria-label={`Switch to ${theme === "dark" ? "light" : "dark"} mode`}
              title={`Switch to ${theme === "dark" ? "light" : "dark"} mode`}
            >
              <span aria-hidden="true">{theme === "dark" ? "☼" : "☾"}</span>
              {theme === "dark" ? "LIGHT" : "DARK"}
            </button>
            <div className="local-badge"><span className="live-dot" /> LOCAL ONLY</div>
          </div>
        </header>
        <section className="content">
          {error && (
            <div className="error-banner" role="alert">
              <div><strong>{sessionExpired ? "Local session expired" : "Could not load data"}</strong><span>{error}</span>
                {sessionExpired && <p>Restart <code>tooler web</code> in your project and open the new one-time URL printed in the terminal. Old session URLs cannot be reused.</p>}
              </div>
              <button onClick={() => { setError(null); setLoading(true); setRetryCount((count) => count + 1); }}>
                {sessionExpired ? "Retry after relaunch" : "Retry"}
              </button>
            </div>
          )}
          {view === "history" ? <RunHistoryView /> : !current ? (
            <div className="empty-state">
              <div className="empty-mark">{"{}"}</div>
              <h1>Your playbooks, at a glance.</h1>
              <p>Add YAML playbooks under <code>{projectRoot ? `${projectRoot}/playbooks` : "./playbooks"}</code> to inspect their tasks and run static checks.</p>
              <div className="safe-note">Read-only preview · Nothing executes from this interface</div>
            </div>
          ) : !current.valid ? (
            <div className="invalid-playbook" role="status">
              <div className="eyebrow">PLAYBOOK NEEDS ATTENTION</div>
              <h1>{current.name}</h1>
              <p><code>{projectRoot}/playbooks/{current.file_name}</code></p>
              <div className="lint-panel has-findings">
                <strong>YAML could not be parsed</strong>
                <p>{current.error ?? "The playbook is invalid or uses unsupported fields."}</p>
              </div>
              <p className="muted">Fix the file and reload the page to inspect its tasks.</p>
            </div>
          ) : (
            <>
              <div className="eyebrow">PLAYBOOK OVERVIEW</div>
              <div className="title-row">
                <div>
                  <h1>{current.name}</h1>
                  <p className="description">{current.description || "No description provided."}</p>
                  {current.modified_at && (
                    <p className="modified-at">
                      Last modified <time dateTime={current.modified_at}>
                        {new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" })
                          .format(new Date(current.modified_at))}
                      </time>
                    </p>
                  )}
                </div>
                <button className="primary-button" onClick={lint}>Run lint check <span>↗</span></button>
              </div>
              <div className="stats">
                <div className="stat"><span className="stat-label">TASKS</span><strong>{current.task_count}</strong></div>
                <div className="stat"><span className="stat-label">FORMAT</span><strong>YAML</strong></div>
                <div className="stat"><span className="stat-label">EXECUTION</span><strong className="read-only">Disabled</strong></div>
              </div>
              {parameters.length > 0 && (
                <section className="parameter-panel">
                  <div className="section-heading"><div><div className="eyebrow">INPUTS</div><h2>Declared parameters</h2></div><span className="muted">{parameters.length} available</span></div>
                  <div className="parameter-list">{parameters.map((parameter) => (
                    <div className="parameter" key={parameter.name}>
                      <div><strong>{parameter.name}</strong>{parameter.description && <span>{parameter.description}</span>}</div>
                      <div className="parameter-flags"><code>{parameter.type}</code>{parameter.required && <small>REQUIRED</small>}</div>
                    </div>
                  ))}</div>
                </section>
              )}
              {findings && (
                <section className={`lint-panel ${findings.length ? "has-findings" : ""}`} aria-label="Static lint results">
                  <div className="panel-heading"><div><div className="eyebrow">STATIC ANALYSIS</div><h2>{findings.length ? `${findings.length} finding${findings.length === 1 ? "" : "s"}` : "No findings"}</h2></div><span className="check-icon">{findings.length ? "!" : "✓"}</span></div>
                  {findings.length > 0 ? findings.map((finding, index) => (
                    <div className={`finding ${finding.severity}`} key={`${finding.task}-${index}`}>
                      <div className="finding-heading"><span className={`severity-badge ${finding.severity}`}>
                        {finding.severity === "error" ? "ERROR" : finding.severity === "warning" ? "WARNING" : "SUGGESTION"}
                      </span>
                        {taskAnchors.has(finding.task)
                          ? <a href={`#task-${taskAnchors.get(finding.task)}`}>{finding.task}</a>
                          : <strong>{finding.task}</strong>}
                      </div>
                      <span>{finding.message}</span>
                    </div>
                  )) : <p className="muted">The static checks did not report any issues.</p>}
                </section>
              )}
              <div className="section-heading">
                <div><div className="eyebrow">TASK FLOW</div><h2>Defined steps</h2></div>
                <div className="task-heading-actions">
                  <span className="muted">{current.task_count} top-level tasks</span>
                  <button className="text-button" onClick={() => setFlowView((value) => !value)} aria-pressed={flowView}>
                    {flowView ? "Tree view" : "Flow view"}
                  </button>
                  {!flowView && tasks.some((task) => hasNestedTasks(task)) && <button className="text-button" onClick={() => { setTreeExpanded((expanded) => !expanded); setTreeRevision((revision) => revision + 1); }}>{treeExpanded ? "Collapse all" : "Expand all"}</button>}
                </div>
              </div>
              {flowView
                ? <TaskFlow tasks={tasks} />
                : <div className="task-list">{tasks.map((task, index) => <TaskCard key={`${task.name}-${index}`} task={task} index={index} path={`${index + 1}`} expandAll={treeExpanded} revision={treeRevision} />)}</div>}
              <div className="safe-note bottom-note">This console only inspects playbooks. No tasks, shell commands, or remote actions are executed.</div>
            </>
          )}
        </section>
      </main>
    </div>
  );
}

function RunHistoryView() {
  const [runs, setRuns] = useState<RunRecord[]>([]);
  const [filter, setFilter] = useState<"all" | "failed">("all");
  const [command, setCommand] = useState("all");
  const [playbook, setPlaybook] = useState("all");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api<{ runs: RunRecord[] }>("/api/v1/history?limit=250")
      .then(({ runs: items }) => setRuns(items))
      .catch((cause: Error) => setError(cause.message))
      .finally(() => setLoading(false));
  }, []);

  const commands = [...new Set(runs.map((run) => run.command))].sort();
  const playbooks = [...new Set(runs.flatMap((run) => run.playbook ? [run.playbook] : []))].sort();
  const visibleRuns = runs.filter((run) =>
    (filter === "all" || run.outcome === "failed") &&
    (command === "all" || run.command === command) &&
    (playbook === "all" || run.playbook === playbook),
  );
  const failedCount = runs.filter((run) => run.outcome === "failed").length;
  return (
      <div className="history-view">
      <div className="eyebrow">LOCAL ACTIVITY</div>
      <div className="title-row history-title">
        <div><h1>Run history</h1><p className="description">Recent Tooler command invocations on this device.</p></div>
      </div>
      <div className="stats history-stats">
        <div className="stat"><span className="stat-label">RECENT RUNS</span><strong>{runs.length}</strong></div>
        <div className="stat"><span className="stat-label">SUCCEEDED</span><strong className="history-success">{runs.length - failedCount}</strong></div>
        <div className="stat"><span className="stat-label">FAILED</span><strong className="history-failed">{failedCount}</strong></div>
      </div>
      <div className="history-toolbar">
        <div className="filter-tabs" aria-label="Filter execution history">
          <button className={filter === "all" ? "selected" : ""} onClick={() => setFilter("all")} aria-pressed={filter === "all"}>All runs</button>
          <button className={filter === "failed" ? "selected" : ""} onClick={() => setFilter("failed")} aria-pressed={filter === "failed"}>Failed</button>
        </div>
        <label className="command-filter">Command
          <select value={command} onChange={(event) => setCommand(event.target.value)} aria-label="Filter by command">
            <option value="all">All commands</option>
            {commands.map((name) => <option key={name} value={name}>{name}</option>)}
          </select>
        </label>
        <label className="command-filter">Playbook
          <select value={playbook} onChange={(event) => setPlaybook(event.target.value)} aria-label="Filter by playbook">
            <option value="all">All playbooks</option>
            {playbooks.map((name) => <option key={name} value={name}>{name}</option>)}
          </select>
        </label>
      </div>
      {loading && <div className="history-empty" role="status">Loading run history…</div>}
      {error && <div className="error-banner" role="alert">{error}<button onClick={() => window.location.reload()}>Reload</button></div>}
      {!loading && !error && visibleRuns.length === 0 && (
        <div className="history-empty"><div className="empty-mark">◷</div><h2>{runs.length ? "No runs match these filters." : "No command history yet."}</h2><p>Tooler records a small summary for selected CLI command families. Run a command such as <code>tooler play</code> to start building this history.</p></div>
      )}
      {!loading && visibleRuns.length > 0 && (
        <div className="run-list" aria-label="Recent command runs">
          {visibleRuns.map((run) => {
            const date = new Date(run.started_at);
            return <article className="run-row" key={run.id}>
              <span className={`run-status ${run.outcome}`} aria-label={run.outcome}>{run.outcome === "success" ? "✓" : "!"}</span>
              <div className="run-main"><strong>tooler {run.command}{run.playbook ? ` · ${run.playbook}` : ""}</strong><time dateTime={run.started_at}>{Number.isNaN(date.getTime()) ? run.started_at : date.toLocaleString()}</time></div>
              <span className={`run-outcome ${run.outcome}`}>{run.outcome}</span>
              <span className="run-duration">{formatDuration(run.duration_ms)}</span>
            </article>;
          })}
        </div>
      )}
      <p className="history-note">History stores command family, playbook filename when applicable, outcome, start time, and duration. It does not include arguments, output, project paths, or task-level details.</p>
    </div>
  );
}

function formatDuration(durationMs: number): string {
  return durationMs < 1000 ? `${durationMs} ms` : `${(durationMs / 1000).toFixed(1)} s`;
}

function hasNestedTasks(task: Task): boolean {
  return Boolean(task.block?.length || task.rescue?.length || task.always?.length || task.parallel?.length);
}

function TaskFlow({ tasks, label = "Task sequence" }: { tasks: Task[]; label?: string }) {
  const branches = [
    ["block", "Block", "block"],
    ["rescue", "Rescue", "rescue"],
    ["always", "Always", "always"],
    ["parallel", "Parallel", "parallel"],
  ] as const;
  return (
    <div className="flow-column" aria-label={label}>
      {tasks.map((task, index) => {
        const nested = branches.filter(([key]) => (task[key] ?? []).length > 0);
        return (
          <div className="flow-step" key={`${task.name}-${index}`}>
            {index > 0 && <div className="flow-edge" aria-hidden="true">↓</div>}
            <article className="flow-node">
              <div className="flow-node-title"><span>{index + 1}</span><strong>{task.name}</strong></div>
              <code>{task.action}</code>
              {task.tags.length > 0 && <small>Tags: {task.tags.join(", ")}</small>}
              {nested.length > 0 && <div className="flow-branches">
                {nested.map(([key, title, className]) => (
                  <section className={`flow-branch ${className}`} key={key} aria-label={`${title} branch`}>
                    <h3>{title}</h3>
                    <TaskFlow tasks={task[key] ?? []} label={`${title} tasks`} />
                  </section>
                ))}
              </div>}
            </article>
          </div>
        );
      })}
    </div>
  );
}

function TaskCard({ task, index, path, expandAll, revision }: { task: Task; index: number; path: string; expandAll: boolean; revision: number }) {
  const branches = [
    ["block", task.block],
    ["rescue", task.rescue],
    ["always", task.always],
    ["parallel", task.parallel],
  ] as const;
  const children = branches.some(([, items]) => items?.length);
  return (
    <details id={`task-${path}`} className={`task-card ${children ? "has-children" : ""}`} key={`${task.name}-${path}-${revision}`} open={expandAll || undefined}>
      <summary className="task-summary">
        <span className="task-number">{String(index + 1).padStart(2, "0")}</span>
        <span className="task-body">
          <span className="task-title">{task.name}</span>
          <span className="task-meta"><span className="action-tag">{task.include ? "include" : task.action}</span>{task.tags.map((tag) => <span className="tag" key={tag}>{tag}</span>)}{task.confirmed === false && <span className="needs-confirm">Needs confirmation</span>}</span>
        </span>
        {children && <span className="task-chevron" aria-hidden="true">⌄</span>}
      </summary>
      {children && <div className="children">
        {branches.map(([label, items]) => items && items.length > 0 && (
          <section className="task-branch" key={label}>
            <h3>{label}</h3>
            <div className="task-list nested-task-list">{items.map((child, childIndex) => <TaskCard key={`${child.name}-${childIndex}`} task={child} index={childIndex} path={`${path}-${label}-${childIndex + 1}`} expandAll={expandAll} revision={revision} />)}</div>
          </section>
        ))}
      </div>}
    </details>
  );
}

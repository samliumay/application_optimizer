'use strict';
/* Unemployment Solver Giga: the whole page in one script, no framework.
 *
 * How it works: every view is plain HTML built from strings (always through esc()),
 * every button carries data-act="name" and one click handler runs actions[name].
 * refresh() polls the server every few seconds and redraws only what changed.
 *
 * Sections: helpers, theme, Auto-Apply, Last 24 hours, Replies, About you,
 * site profiles, Career pages, Apply yourself, Jobs, Copy answers, actions, events.
 */

// ---------- Helpers ----------
const $ = (id) => document.getElementById(id);
/** Escape text for use inside HTML. Every value from the server goes through this. */
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
/** The file name at the end of a path. */
const file = (p) => String(p || '').split('/').pop();
/** Only http(s) links may become hrefs. */
const safeUrl = (u) => (/^https?:\/\//i.test(u || '') ? u : '');
const shotUrl = (p) => `/api/auto/screenshot?path=${encodeURIComponent(p)}`;
const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
/** "30 Dec, 14:05" in the user's locale. */
const dateTime = (d) => new Date(d).toLocaleString([], { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
/** "Wed 30 Dec" for a date or date-time string. */
const day = (iso) => new Date(iso.length > 10 ? iso : `${iso}T12:00`).toLocaleDateString([], { weekday: 'short', day: 'numeric', month: 'short' });
/** A small status label. kind: sent, wait, bad, run, or empty for neutral. */
const badge = (text, kind = '') => `<span class="badge ${kind}">${esc(text)}</span>`;
/** The arrow shown on rows that open. */
const CHEV = '<span class="chev" aria-hidden="true"></span>';

// "other" expands to every feed that has no checkbox of its own.
const OTHER = ['arbeitnow', 'remotive', 'remoteok', 'himalayas', 'weworkremotely', 'nato_unjobnet', 'manual'];
const SOURCES = ['ats', 'linkedin', 'kariyer', 'indeed', 'baykar'];

// Finished runs in History: [label, badge kind]
const RUN_STATUS = {
  applied: ['Sent', 'sent'], already_applied: ['Already applied', 'sent'], failed: ['Failed', 'bad'],
  skipped: ['Skipped', ''], cancelled: ['Cancelled', ''], running: ['Applying', 'run'], queued: ['Queued', 'run'],
};
// Job statuses in the Jobs list and detail: [label, badge kind]
const JOB_STATUS = {
  new: ['New', ''], shortlisted: ['Shortlisted', 'run'], applied: ['Applied', 'sent'], interview: ['Interview', 'sent'],
  offer: ['Offer', 'sent'], rejected: ['Rejected', 'bad'], skipped: ['Skipped', ''],
};
const jobBadge = (status) => { const [label, kind] = JOB_STATUS[status] || [status, '']; return badge(label, kind); };

const state = {
  picks: {}, meta: null, jobs: [], job: null, status: null, drafts: {}, human: [], about: null,
  waitSig: '', humanSig: '', histSig: '', repliesSig: '', sitesSig: '', pagesSig: '',
  loadSeq: 0, jobSeq: 0, settingsDirty: false, aboutDirty: false, seenSent: null,
};

/** GET (no body) or POST JSON. Throws with the server's message when it says no. */
async function api(path, body) {
  const res = await fetch(path, body === undefined ? {} : {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body),
  });
  const data = await res.json();
  if (!res.ok || data.ok === false || data.error) throw new Error(data.error || `Request failed (${res.status})`);
  return data;
}

/** A short message at the bottom of the page for five seconds. */
function toast(text) {
  const el = $('toast');
  el.textContent = text; el.hidden = false;
  clearTimeout(toast.t); toast.t = setTimeout(() => { el.hidden = true; }, 5000);
}

/** Ask before doing something real. Resolves true only if the person pressed the yes button. */
function confirmThen(title, text, yes) {
  $('confirmTitle').textContent = title; $('confirmText').textContent = text; $('confirmYes').textContent = yes;
  const dlg = $('confirmDialog');
  return new Promise((resolve) => {
    let ok = false;
    $('confirmYes').onclick = () => { ok = true; dlg.close(); };
    dlg.addEventListener('close', () => resolve(ok), { once: true });
    dlg.showModal();
  });
}

// ---------- Theme: system, light or dark, remembered in this browser ----------
const THEMES = ['system', 'light', 'dark'];
const currentTheme = () => document.documentElement.dataset.theme || 'system';
function applyTheme(theme) {
  const root = document.documentElement;
  if (theme === 'system') delete root.dataset.theme; else root.dataset.theme = theme;
  try { if (theme === 'system') localStorage.removeItem('theme'); else localStorage.setItem('theme', theme); } catch { /* private mode */ }
  $('themeBtn').textContent = `Theme: ${theme}`;
}

// ---------- Auto-Apply: the status panel ----------
/** What the panel says: [state, title, text]. state is off, busy or waiting. */
function heroCopy(st) {
  const ap = st.autopilot, job = st.current_job;
  const event = String(st.last_event || '').replace(/^\[[\d:]+\] /, '');
  if (job) return ['busy', `Applying to ${job.company}`, job.title];
  if (ap.phase === 'preparing') return ['busy', 'Preparing NATO applications', event];
  if (st.profile_task) return ['busy', `Working on your ${st.profile_task} profile`, event];
  if (st.discover_running || ap.phase === 'harvesting') return ['busy', 'Looking for new jobs', event];
  if (!ap.enabled) {
    if (st.apply_running) return ['busy', 'Finishing the current application', event];
    return ['off', 'Auto-apply is off', `When it is on, it finds jobs${ap.region === 'turkey' ? ' in Turkey' : ''}, fills in the forms and sends applications scoring ${ap.min_score} or more. It answers the questions itself and skips any job that would need you.`];
  }
  if (ap.phase === 'waiting') return ['waiting', nextRoundTitle(ap.next_cycle_at), event];
  return ['busy', 'Auto-apply is running', event];
}

/** "Next round at 14:00", "Next round tomorrow at 09:00" or "Waiting to start". */
function nextRoundTitle(nextAt) {
  const at = nextAt ? new Date(nextAt * 1000) : null;
  if (!at || at <= new Date()) return 'Waiting to start';
  const when = at.toDateString() !== new Date().toDateString() ? 'tomorrow at ' : 'at ';
  return `Next round ${when}${at.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`;
}

const STATE_LABEL = { off: 'Off', busy: 'Working', waiting: 'Waiting for the next round' };
const BLOCKED_WHY = {
  paused_login: 'asked for a login', paused_captcha: 'showed a CAPTCHA',
  no_progress: 'gave several jobs in a row that were closed, already applied to or could not be sent',
};

function renderStatus(st) {
  const [mode, title, text] = heroCopy(st);
  const on = st.autopilot.enabled || st.running;
  const shown = on ? mode : 'off';
  $('hero').dataset.state = shown;
  $('heroState').textContent = STATE_LABEL[shown];
  if ($('heroTitle').textContent !== title) $('heroTitle').textContent = title;
  if ($('heroText').textContent !== text) $('heroText').textContent = text;
  renderPower(st, on);
  renderDay(st);
  renderProblems(st);
  if (!state.settingsDirty) fillSettings(st);
  renderEngine(st.preflight.engine);
  renderWaiting(st.paused_runs || []);
}

/** The on/off button. While stopping it becomes "Stop now", which ends the current application too. */
function renderPower(st, on) {
  const btn = $('powerBtn');
  const stopping = st.stop_requested && st.running;
  btn.disabled = false;
  btn.dataset.on = on ? '1' : '';
  btn.textContent = stopping ? 'Stop now' : on ? 'Turn off' : 'Turn on';
  btn.dataset.force = stopping ? '1' : '';
}

/** Today's slots: one cell per application allowed today, filled when sent. */
function renderDay(st) {
  const cap = st.max_per_day, sent = st.applied_today;
  $('day').innerHTML = Array.from({ length: Math.max(cap, sent) }, (_, i) =>
    `<i class="${i < sent ? 'sent' : i === sent && st.current_job ? 'now' : ''}"></i>`).join('');
  $('dayText').textContent = `${sent} of ${cap} applications sent today`;
  $('day').setAttribute('aria-label', $('dayText').textContent);
}

/** Setup problems and paused platforms, shown under the panel. */
function renderProblems(st) {
  const blocked = Object.entries(st.autopilot.blocked_portals || {}).map(([portal, why]) =>
    `${portal} ${BLOCKED_WHY[why]}, so other platforms are used until the next round.`);
  const all = [...(st.setup_problem ? [st.setup_problem] : []), ...(st.preflight.warnings || []), ...blocked];
  const html = all.map((w) => `<p>${esc(w)}</p>`).join('');
  if ($('problems').innerHTML !== html) $('problems').innerHTML = html;
}

// ---------- Auto-Apply: engine and settings ----------
/** One line about the engine: which one, its model, login and quota. */
function engineText(e) {
  if (!e) return '';
  const where = e.path ? `${e.label} (${e.model})` : `${e.label} is not installed`;
  const login = e.signed_in === false ? ', not signed in' : e.signed_in ? ', signed in' : '';
  const left = (e.quota || []).filter((q) => q.group.toLowerCase().includes(e.model.startsWith('claude-') ? 'claude' : 'gemini'))
    .map((q) => `${q.window.replace(' Limit Remaining', '').toLowerCase()} ${q.remaining}% left`).join(', ');
  return `Using ${where}${login}${left ? `. Quota: ${left}` : ''}.`;
}

/** The engine in the sidebar, so it is visible from every view. */
function renderEngine(e) {
  if (!e) return;
  const text = e.path ? `${e.label}, ${e.model}${e.chosen ? '' : ' (automatic)'}` : `${e.label} is not installed`;
  if ($('engineSide').textContent !== text) $('engineSide').textContent = text;
}

function fillSettings(st) {
  const f = $('settings').elements, ap = st.autopilot, e = st.preflight.engine;
  if (e) { f.ai_engine.value = e.chosen || ''; f.agy_model.value = e.agy_model_set || ''; f.agy_model.placeholder = e.agy_model; }
  $('engineState').textContent = engineText(e);
  f.region.value = ap.region; f.min_score.value = ap.min_score; f.kariyer_min_score.value = ap.kariyer_min_score ?? 55; f.max_per_day.value = st.max_per_day;
  f.max_per_company.value = ap.max_per_company; f.interval_minutes.value = ap.interval_minutes;
  f.only_shortlisted.checked = ap.only_shortlisted; f.discover.checked = ap.discover; f.prepare_nato.checked = ap.prepare_nato; f.easy_apply_first.checked = ap.easy_apply_first;
  for (const box of f.source) {
    box.checked = !ap.sources.length || ap.sources.includes(box.value === 'other' ? OTHER[0] : box.value);
  }
  for (const box of f.site) box.checked = ap.sources.includes(box.value);
}

/** Save the engine choice right away, so switching between Claude Code and Antigravity is one click. */
async function saveEngine() {
  const f = $('settings').elements;
  await api('/api/settings/engine', { ai_engine: f.ai_engine.value, agy_model: f.agy_model.value });
  const picked = { claude: 'Claude Code', antigravity: 'Antigravity' }[f.ai_engine.value] || 'the engine that is installed';
  toast(`Saved. New work uses ${picked}.`);
  await refresh();
}

// ---------- Auto-Apply: Needs you ----------
const shotsHtml = (shots) => (shots || []).length ? `<div class="shots">${shots.map((p) =>
  `<button data-act="shot" data-path="${esc(p)}" aria-label="Open screenshot ${esc(file(p))}"><img src="${esc(shotUrl(p))}" alt="" loading="lazy"></button>`).join('')}</div>` : '';

function renderWaiting(runs) {
  $('waitCount').textContent = runs.length || '';
  $('waitSection').hidden = !runs.length;
  const sig = JSON.stringify(runs.map((r) => [r.id, r.status, r.question_needed, r.error_message, r.screenshots]));
  if (sig === state.waitSig) return;
  state.waitSig = sig;
  // Keep the caret in an answer box that is being typed in while the list redraws.
  const active = document.activeElement?.id, caret = document.activeElement?.selectionStart;
  $('waiting').innerHTML = runs.map(waitHtml).join('');
  if (active?.startsWith('answer') && $(active)) { $(active).focus(); $(active).setSelectionRange(caret, caret); }
}

/** Per paused status: [badge, badge kind, what happened, why, main button]. */
function waitKind(r, btn) {
  const kinds = {
    paused_question: ['Your answer', 'wait', 'This form asks you to write the answers yourself', r.question_needed || 'An extra answer is required.', btn('resume', 'Save answer and apply', 'primary', 'data-mode="auto_submit"')],
    paused_review: ['Ready to send', 'run', 'Filled in and ready to send', r.error_message, btn('resume', 'Send application', 'primary', 'data-mode="auto_submit"')],
    paused_login: ['Login needed', 'wait', `${r.portal} needs you to log in`, r.error_message || 'Open the Login Browser, sign in, close that window, then try again.', btn('resume', 'Try again', 'primary')],
    paused_captcha: ['Robot test', 'wait', 'The site showed a CAPTCHA', r.error_message || 'Apply on the site yourself, or try again later.', btn('resume', 'Try again')],
    paused_unverified: ['Check if sent', 'bad', 'It may already be sent', 'The worker stopped before it could confirm. Check your email or the site before trying again.', btn('resume', 'Not sent, try again')],
  };
  return kinds[r.status] || ['Stopped', 'bad', 'Stopped', r.error_message, btn('resume', 'Try again')];
}

function waitHtml(r) {
  const btn = (act, label, cls = '', extra = '') => `<button class="${cls}" data-act="run" data-run="${r.id}" data-do="${act}" ${extra}>${label}</button>`;
  const [tag, kind, title, why, primary] = waitKind(r, btn);
  const url = safeUrl(r.url);
  const answerBox = r.status === 'paused_question' ? `
    <label>Your answer<textarea id="answer${r.id}" data-draft="${r.id}" rows="3">${esc(state.drafts[r.id] || '')}</textarea></label>
    <label class="check"><input type="checkbox" id="save${r.id}" checked> Remember this answer for other applications</label>` : '';
  return `<div class="needs card">
    <div class="needs-head"><div><h3>${esc(r.company)}: ${esc(r.title)}</h3><p class="meta">${esc(title)}</p></div>${badge(tag, kind)}</div>
    ${why ? `<div class="why">${esc(why)}</div>` : ''}
    ${answerBox}
    ${shotsHtml(r.screenshots)}
    <div class="actions">${primary}${btn('mark_applied', 'I applied myself')}${btn('skip', 'Skip job')}
      ${url ? `<a href="${esc(url)}" target="_blank" rel="noopener">Open job page</a>` : ''}</div>
  </div>`;
}

// ---------- Auto-Apply: History ----------
function renderHistory(all) {
  const runs = all.filter((r) => !r.status.startsWith('paused_'));
  const sig = JSON.stringify(runs.map((r) => [r.id, r.status]));
  if (sig === state.histSig) return;
  state.histSig = sig;
  const open = new Set([...document.querySelectorAll('.run[open]')].map((d) => d.dataset.id));
  $('clearBtn').hidden = !runs.length;
  $('history').innerHTML = (runs.length ? engineSummary(runs) : '') + runs.map((r) => runHtml(r, open.has(String(r.id)))).join('')
    || '<p class="empty">No applications yet. Each application auto-apply sends, skips or fails is listed here, with its steps and screenshots.</p>';
}

const ENGINE_NAMES = { claude: 'Claude', antigravity: 'Antigravity' };

/** Minutes a finished run took, or null. */
function runMinutes(r) {
  const ms = new Date(r.finished_at) - new Date(r.started_at);
  return r.finished_at && r.started_at && ms >= 0 ? ms / 60000 : null;
}

/** One line per AI engine: how many runs it sent, and the middle run time, to compare the engines. */
function engineSummary(runs) {
  const by = {};
  for (const r of runs) if (ENGINE_NAMES[r.ai_engine]) (by[r.ai_engine] ||= []).push(r);
  const parts = Object.entries(by).map(([engine, list]) => {
    const sent = list.filter((r) => r.status === 'applied').length;
    const mins = list.map(runMinutes).filter((m) => m !== null).sort((a, b) => a - b);
    const mid = mins.length ? ` · typically ${mins[Math.floor(mins.length / 2)].toFixed(1)} min` : '';
    return `${ENGINE_NAMES[engine]}: ${sent} of ${list.length} sent${mid}`;
  });
  return parts.length ? `<p class="meta">${esc(parts.join('   ·   '))}</p>` : '';
}

function runHtml(r, isOpen) {
  const [label, kind] = RUN_STATUS[r.status] || [r.status, ''];
  const note = r.confirmation_text || r.error_message;
  const steps = r.steps.length ? `<ol>${r.steps.map((s) => `<li>${esc(typeof s === 'string' ? s : JSON.stringify(s))}</li>`).join('')}</ol>` : '';
  return `<details class="run" data-id="${r.id}" ${isOpen ? 'open' : ''}>
    <summary>${CHEV}<span class="who"><strong>${esc(r.company)}</strong>${esc(r.title)}</span>${badge(label, kind)}<span class="when">${esc(dateTime(r.finished_at || r.started_at))}</span></summary>
    <div class="body">${note ? `<p class="prose">${esc(note)}</p>` : ''}${steps}
      <p class="meta">CV used: ${esc(file(r.cv_used))}${ENGINE_NAMES[r.ai_engine] ? ` · ${ENGINE_NAMES[r.ai_engine]}` : ''}${runMinutes(r) !== null ? ` · ${runMinutes(r).toFixed(1)} min` : ''}</p>${shotsHtml(r.screenshots)}</div></details>`;
}

/** Poll the server and redraw. Faster while something is running. */
async function refresh() {
  clearTimeout(refresh.t);
  try {
    const [st, runs, summary] = await Promise.all([api('/api/auto/status'), api('/api/auto/runs?limit=100'), api('/api/summary')]);
    state.status = st;
    renderStatus(st); renderHistory(runs.runs); renderSummary(summary);
    $('jobTotal').textContent = st.stats.total;
    $('humanTotal').textContent = st.human_count || '';
    if (!$('humanView').hidden) await loadHuman();
    if (!$('aboutView').hidden) await loadSites();
    if (!$('pagesView').hidden) await loadPages();
    // Reload the job list when a job was found or sent in the background.
    const settled = `${st.stats.total}/${st.stats.by_status.applied || 0}`;
    if (state.seenSent !== null && state.seenSent !== settled && !$('jobsView').hidden) loadJobs();
    state.seenSent = settled;
  } catch (err) {
    $('hero').dataset.state = 'off';
    $('heroState').textContent = 'Not connected';
    $('heroTitle').textContent = 'Not connected';
    $('heroText').textContent = 'Start the app with: giga serve';
    $('powerBtn').disabled = true;
  }
  refresh.t = setTimeout(refresh, state.status?.running ? 2500 : 6000);
}

// ---------- Last 24 hours ----------
function summaryLines(s) {
  const n = (k) => s.runs[k] || 0, lines = [];
  if (n('applied') || n('already_applied') || n('skipped') || n('failed')) {
    const names = s.sent.slice(0, 8).map((x) => x.company).join(', ');
    lines.push(`${plural(n('applied'), 'application')} sent${s.sent.length ? `: ${names}${s.sent.length > 8 ? ` and ${s.sent.length - 8} more` : ''}` : ''}`);
    const rest = [[n('skipped'), 'skipped'], [n('already_applied'), 'already applied to before'], [n('failed'), 'failed']].filter(([c]) => c);
    if (rest.length) lines.push(rest.map(([c, t]) => `${c} ${t}`).join(', '));
  }
  if (s.human) lines.push(`${plural(s.human, 'job')} waiting under Apply yourself`);
  for (const i of s.interviews) lines.push(`Interview with ${i.company}: ${day(i.at)} ${new Date(i.at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`);
  for (const c of s.closing) lines.push(`${c.title} closes ${day(c.closes)}`);
  if (s.quiet) lines.push(`${plural(s.quiet, 'application')} without a reply for 2 weeks`);
  return lines;
}

function renderSummary(s) {
  const lines = summaryLines(s);
  const html = `<h2>Last 24 hours and coming up</h2><ul>${lines.map((l) => `<li>${esc(l)}</li>`).join('')}</ul>`;
  $('summary').hidden = !lines.length;
  if (renderSummary.last !== html) { renderSummary.last = html; $('summary').innerHTML = html; }
}

// ---------- Replies ----------
const REPLY = [['applied', 'No reply yet'], ['interview', 'Interview'], ['offer', 'Offer'], ['rejected', 'Rejected']];
async function loadReplies() {
  const { jobs } = await api('/api/applications');
  const sig = JSON.stringify(jobs.map((j) => [j.id, j.status, j.interview_at]));
  if (sig === state.repliesSig || document.activeElement?.dataset.interview) return; // do not redraw a date being typed
  state.repliesSig = sig;
  if (!jobs.length) { $('replies').innerHTML = '<p class="empty">No applications yet. Once one is sent, it appears here so you can note the company\'s answer.</p>'; return; }
  const tally = REPLY.map(([s, label]) => [label, jobs.filter((j) => j.status === s).length]).filter(([, n]) => n);
  $('replies').innerHTML = `<div class="tally">${tally.map(([l, n]) => `<div><strong>${n}</strong><span>${esc(l)}</span></div>`).join('')}</div>
    <div class="list">${jobs.map(replyHtml).join('')}</div>`;
}

function replyHtml(j) {
  const url = safeUrl(j.url);
  const title = url ? `<a href="${esc(url)}" target="_blank" rel="noopener">${esc(j.title)}</a>` : esc(j.title);
  const sent = j.applied_at ? `, sent ${esc(day(j.applied_at))}` : '';
  const quiet = j.quiet ? '<span class="late">No reply for 2 weeks. A short follow-up is reasonable.</span>' : '';
  const date = j.status === 'interview'
    ? `<input type="datetime-local" data-interview="${j.id}" value="${esc(j.interview_at)}" aria-label="Interview time, ${esc(j.company)}">` : '<span></span>';
  const pick = `<select data-reply="${j.id}" aria-label="Reply from ${esc(j.company)}">${REPLY.map(([s, l]) => `<option value="${s}" ${s === j.status ? 'selected' : ''}>${l}</option>`).join('')}</select>`;
  return `<div class="reply"><div><strong>${title}</strong><div class="meta">${esc(j.company)}${sent}${quiet}</div></div>${date}${pick}</div>`;
}

// ---------- About you ----------
const DETAILS = [['full_name', 'Full name'], ['email', 'Email', 'email'], ['phone', 'Phone, with country code', 'tel'], ['location', 'City and country'],
  ['nationality', 'Nationality'], ['availability', 'When you can start'], ['linkedin', 'LinkedIn', 'url'], ['github', 'GitHub', 'url'], ['website', 'Website', 'url']];
const EDU = [['degree', 'Degree'], ['institution', 'School'], ['dates', 'Dates'], ['gpa', 'Grade'], ['focus', 'Focus'], ['notes', 'Notes']];
const QUESTIONS = {
  years_of_experience: 'Years of experience', education_level: 'Highest education', english_proficiency: 'English level', turkish_proficiency: 'Turkish level',
  work_auth_turkey: 'May you work in Turkey?', work_auth_eu_uk_us: 'May you work in the EU, UK or US?', willing_to_relocate: 'Would you relocate?',
  work_mode_preference: 'Office, hybrid or remote', notice_period_en: 'Notice period (English forms)', notice_period_tr: 'Notice period (Turkish forms)',
  salary_expectation_turkey: 'Salary for jobs in Turkey', salary_expectation_abroad: 'Yearly salary for jobs abroad', high_school: 'High school', linux_experience: 'Linux experience', background_check: 'Do you accept a background check?', salary_policy: 'What to do when a salary is asked elsewhere', driving_licence: 'Driving licence', eeo_policy: 'Voluntary questions on gender, ethnicity or disability',
};
const TIER_NAMES = [['general', 'Turkey'], ['global', 'Abroad'], ['nato', 'NATO']];
const TRACK_NAMES = [['ai', 'AI'], ['cyber', 'Cyber security'], ['devsecops', 'DevSecOps'], ['software', 'Software'], ['embedded', 'Embedded']];
const removeBtn = '<button type="button" data-act="aboutRemove">Remove</button>';
// One repeatable entry of each list on the page
const itemHtml = {
  education: (e = {}) => `<div class="item" data-item="education" data-orig="${esc(JSON.stringify(e))}"><div class="fields">${EDU.map(([k, l]) => `<label>${l}<input data-k="${k}" value="${esc(e[k])}"></label>`).join('')}</div>${removeBtn}</div>`,
  text: (list, v = '', label = 'Entry') => `<div class="item" data-item="${list}"><textarea rows="${Math.min(6, Math.max(2, Math.ceil(v.length / 85)))}" aria-label="${label}">${esc(v)}</textarea>${removeBtn}</div>`,
  answer: (group, q = '', a = '') => `<div class="item" data-item="${group}"><div class="pair"><textarea rows="2" data-k="q" placeholder="Question" aria-label="Question">${esc(q)}</textarea><textarea rows="2" data-k="a" placeholder="Your answer" aria-label="Answer">${esc(a)}</textarea></div>${removeBtn}</div>`,
};
const cvFileOptions = (files, value, none) => `<option value="">${none}</option>${[...new Set([...files, value])].filter(Boolean).map((p) => `<option value="${esc(p)}" ${p === value ? 'selected' : ''}>${esc(file(p))}${files.includes(p) ? '' : ' (file not found)'}</option>`).join('')}`;
const cvSelect = (name, files, value, none) => `<select name="${name}" aria-label="CV">${cvFileOptions(files, value, none)}</select>`;

async function loadAbout() {
  await loadSites();
  if (state.about && state.aboutDirty) return; // keep unsaved edits
  state.about = await api('/api/profile');
  renderAbout(state.about);
}

function renderAbout(a) {
  $('about').innerHTML = [aboutCv(a), aboutGuide(a.guidance), aboutDetails(a), aboutLists(a), aboutAnswers(a.answers),
    '<div class="save-bar"><button type="submit" class="primary">Save</button><span class="meta" id="aboutState"></span></div>'].join('');
  aboutChanged(false);
}

const addBtn = (what, label) => `<div><button type="button" data-act="aboutAdd" data-list="${what}">${label}</button></div>`;
const lines = (v) => esc((v || []).join('\n'));

function aboutCv(a) {
  return `<section><h2>Your CV</h2>
    <label>Add a CV (PDF)<input type="file" id="cvFile" accept="application/pdf,.pdf"></label>
    <label>CV to send ${cvSelect('master_cv', a.cv_files, a.master_cv, 'None yet')}</label>
    <div class="actions"><button type="button" data-act="aboutRead">Fill in this page from the CV</button><span class="meta">The AI engine reads it. You check the result before saving.</span></div>
    <details><summary>Send a different CV for some jobs</summary><div class="cv-grid"><span></span>${TIER_NAMES.map(([, l]) => `<strong>${l}</strong>`).join('')}
      ${TRACK_NAMES.map(([k, l]) => `<span>${l}</span>${TIER_NAMES.map(([t]) => cvSelect(`cv_${t}_${k}`, a.cv_files, a.cvs[t][k], 'Same as above')).join('')}`).join('')}</div></details></section>`;
}

function aboutGuide(g) {
  return `<section><h2>Instructions for the agent</h2>
    <label>What should it do, avoid or keep in mind?<textarea name="guide_text" rows="5" placeholder="For example: Skip jobs that need shift work. Prefer hybrid. Write Turkish answers formally. Do not mention my current employer.">${esc(g.text)}</textarea></label>
    <div class="fields">
      <label>Job titles to look for, one per line<textarea name="guide_titles" rows="4" placeholder="Backend Developer">${lines(g.search_titles)}</textarea></label>
      <label>Always apply to these companies, one per line<textarea name="guide_want" rows="4" placeholder="ASELSAN">${lines(g.want_companies)}</textarea></label>
      <label>Never apply to these companies, one per line<textarea name="guide_companies" rows="4">${lines(g.avoid_companies)}</textarea></label>
      <label>Never apply if the title has these words, one per line<textarea name="guide_words" rows="4" placeholder="Intern">${lines(g.avoid_words)}</textarea></label></div>
    <p class="meta">Companies under "Always apply" go first and need a match of only 40. Job titles are added to the searches in config/companies.json, up to 8. It never solves robot tests and never states something untrue, whatever you write here.</p></section>`;
}

function aboutDetails(a) {
  return `<section><h2>Your details</h2><div class="fields">${DETAILS.map(([k, l, type = 'text']) =>
    `<label>${l}<input name="id_${k}" type="${type}" value="${esc(a.identity[k])}" ${k === 'full_name' || k === 'email' ? 'required' : ''}></label>`).join('')}</div></section>`;
}

function aboutLists(a) {
  return `<section><h2>Education</h2><div data-list="education">${a.education.map((e) => itemHtml.education(e)).join('')}</div>${addBtn('education', 'Add education')}</section>
    <section><h2>Work experience</h2><p class="meta">One box per job: role, company, dates, what you did.</p><div data-list="experience_summary">${a.experience_summary.map((v) => itemHtml.text('experience_summary', v)).join('')}</div>${addBtn('experience_summary', 'Add job')}</section>
    <section><h2>Projects</h2><div data-list="embedded_and_systems">${a.embedded_and_systems.map((v) => itemHtml.text('embedded_and_systems', v)).join('')}</div>${addBtn('embedded_and_systems', 'Add project')}</section>
    <section><h2>Certificates</h2><label>One per line<textarea name="certifications" rows="${Math.max(3, a.certifications.length)}">${lines(a.certifications)}</textarea></label></section>`;
}

function aboutAnswers(ans) {
  const keys = [...new Set([...Object.keys(QUESTIONS), ...Object.keys(ans.auto_answers)])];
  const fixed = keys.map((k) => `<label>${esc(QUESTIONS[k] || k.replace(/_/g, ' '))}<textarea rows="${(ans.auto_answers[k] || '').length > 90 ? 3 : 1}" data-auto="${esc(k)}">${esc(ans.auto_answers[k])}</textarea></label>`).join('');
  const own = [...ans.quick_fields.map((x) => itemHtml.answer('quick_fields', x.label, x.value)),
    ...ans.standard_answers.map((x) => itemHtml.answer('standard_answers', x.label, x.value)),
    ...ans.learned_answers.map((x) => itemHtml.answer('learned_answers', x.question, x.answer))].join('');
  return `<section><h2>Answers for forms</h2><p class="meta">Leave a box empty if you do not want to answer. If a form requires it, that job is skipped.</p>
    <div class="fields">${fixed}</div>
    <div data-list="learned_answers">${own}</div>
    ${addBtn('learned_answers', 'Add question and answer')}</section>`;
}

function aboutChanged(dirty = true) {
  state.aboutDirty = dirty;
  $('aboutState').textContent = dirty ? 'You have unsaved changes.' : '';
}

/** Read the whole About you form back into the shape /api/profile expects. */
function collectAbout() {
  const f = $('about').elements, all = (sel) => [...$('about').querySelectorAll(sel)];
  const split = (name) => f[name].value.split('\n').map((x) => x.trim()).filter(Boolean);
  const texts = (list) => all(`[data-item=${list}] textarea`).map((t) => t.value);
  const pairs = (group, q, a) => all(`[data-item=${group}]`).map((d) => ({ [q]: d.querySelector('[data-k=q]').value, [a]: d.querySelector('[data-k=a]').value }));
  return {
    identity: Object.fromEntries(DETAILS.map(([k]) => [k, f[`id_${k}`].value])),
    education: all('[data-item=education]').map((d) => ({ ...JSON.parse(d.dataset.orig), ...Object.fromEntries([...d.querySelectorAll('input')].map((i) => [i.dataset.k, i.value])) })),
    experience_summary: texts('experience_summary'), embedded_and_systems: texts('embedded_and_systems'), certifications: split('certifications'),
    guidance: { text: f.guide_text.value, search_titles: split('guide_titles'), want_companies: split('guide_want'), avoid_companies: split('guide_companies'), avoid_words: split('guide_words') },
    master_cv: f.master_cv.value,
    cvs: Object.fromEntries(TIER_NAMES.map(([t]) => [t, Object.fromEntries(TRACK_NAMES.map(([k]) => [k, f[`cv_${t}_${k}`].value]))])),
    answers: {
      auto_answers: Object.fromEntries(all('[data-auto]').map((t) => [t.dataset.auto, t.value])),
      quick_fields: pairs('quick_fields', 'label', 'value'), standard_answers: pairs('standard_answers', 'label', 'value'), learned_answers: pairs('learned_answers', 'question', 'answer'),
      learned_loaded: state.about.answers.learned_answers.map((x) => x.question),
    },
  };
}

/** Upload a picked PDF, then offer it in every CV list (selected as the main CV). */
async function uploadCv(input) {
  const picked = input.files[0];
  if (!picked) return;
  if (picked.size > 10 * 1024 * 1024) throw new Error('The CV must be smaller than 10 MB.');
  const url = await new Promise((resolve, reject) => { const r = new FileReader(); r.onload = () => resolve(r.result); r.onerror = () => reject(new Error('The file could not be read.')); r.readAsDataURL(picked); });
  const { path, cv_files } = await api('/api/profile/cv', { name: picked.name, data: url.split(',')[1] || '' });
  for (const sel of $('about').querySelectorAll('select')) {
    const value = sel.name === 'master_cv' ? path : sel.value;
    sel.innerHTML = cvFileOptions(cv_files, value, esc(sel.options[0].textContent));
  }
  state.about.cv_files = cv_files;
  aboutChanged(); toast('CV added. Save the page to use it.');
}

// ---------- Your own LinkedIn and Kariyer.net profiles ----------
const SITE_NAMES = { linkedin: 'LinkedIn', kariyer: 'Kariyer.net' };
async function loadSites() {
  const { sites, running } = await api('/api/profile/sites');
  const sig = JSON.stringify([sites, running]);
  if (sig === state.sitesSig) return;
  state.sitesSig = sig;
  $('sites').innerHTML = `<h2>Your LinkedIn and Kariyer.net profiles</h2>
    <p class="meta">Finds what is missing or wrong, compared with this page. Nothing is changed until you choose what to fill in. Sign in through Login Browser first.</p>
    ${Object.entries(sites).map(([site, s]) => siteHtml(site, s, running)).join('')}`;
}

function siteNote(name, s, running, open, saved) {
  if (running === name) return 'Working in the browser. This can take several minutes.';
  if (s.message) return s.message;
  if (!s.checked_at) return 'Not checked yet.';
  return `Checked ${dateTime(s.checked_at)}. ${open.length ? `${open.length} to fill in` : 'Nothing left to fill in'}${saved ? `, ${saved} saved` : ''}.`;
}

function siteHtml(site, s, running) {
  const name = SITE_NAMES[site], open = s.changes.filter((c) => c.state !== 'saved'), saved = s.changes.length - open.length;
  const change = (c) => `<div class="change"><label class="check"><input type="checkbox" data-change="${c.id}" ${c.state === 'open' ? 'checked' : ''}> <strong>${esc(c.section)}</strong></label>
      <p class="meta">${esc(c.reason)}</p>${c.detail ? `<p class="late">${esc(c.detail)}</p>` : ''}
      ${c.current ? `<details><summary>What it says now</summary><p class="prose">${esc(c.current)}</p></details>` : ''}
      <textarea rows="${Math.min(8, Math.max(1, c.new.split('\n').length, Math.ceil(c.new.length / 95)))}" data-new="${c.id}" aria-label="New text for ${esc(c.section)}">${esc(c.new)}</textarea></div>`;
  return `<div class="site" data-site="${site}">
    <div class="head-row"><h3>${name}</h3><button type="button" data-act="siteCheck" data-site="${site}" ${running ? 'disabled' : ''}>${s.checked_at ? 'Check again' : 'Check profile'}</button></div>
    <p class="meta" role="status">${esc(siteNote(name, s, running, open, saved))}</p>
    ${open.map(change).join('')}
    ${open.length ? `<div class="actions"><button type="button" class="primary" data-act="siteFill" data-site="${site}" ${running ? 'disabled' : ''}>Fill in selected</button></div>` : ''}</div>`;
}

// ---------- Career pages ----------
async function loadPages() {
  const { pages, reading } = await api('/api/career-pages');
  const sig = JSON.stringify([pages, reading]);
  if (sig === state.pagesSig) return;
  state.pagesSig = sig;
  $('pages').innerHTML = pages.map((p) => pageHtml(p, reading)).join('')
    || '<p class="empty">No career pages yet. Paste a company\'s career page above and its open jobs are added to your list.</p>';
}

function pageHtml(p, reading) {
  const note = reading === p.url ? 'Reading the page. This can take several minutes.' : p.message
    || (!p.read_at ? 'Not read yet. Auto-apply reads it in its next round.' : `${plural(p.found, 'job')} found, ${p.new} new. Read ${dateTime(p.read_at * 1000)}.`);
  const btn = (act, label) => `<button type="button" data-act="${act}" data-url="${esc(p.url)}" ${reading ? 'disabled' : ''}>${label}</button>`;
  return `<div class="site"><div class="head-row"><h3><a href="${esc(safeUrl(p.url))}" target="_blank" rel="noopener">${esc(p.url.replace(/^https?:\/\//, ''))}</a></h3>
      ${p.apply_all ? badge('Every job', 'run') : badge('Minimum score')}</div>
    <p class="meta" role="status">${esc(note)}</p>
    <p class="meta">${p.apply_all ? 'Applies to every job on this page.' : 'Applies to jobs that reach your minimum score.'}</p>
    <div class="actions">${btn('pageRead', 'Look again')}${btn('pageRemove', 'Remove')}</div></div>`;
}

// ---------- Apply yourself ----------
// Groups in the order they are shown: [reason, title, what to do]
const HUMAN = [
  ['paused_unverified', 'Check if it was sent', 'The worker stopped before the site confirmed. Look for a confirmation email first.'],
  ['nato', 'NATO', 'Each vacancy gets a requirement check. A letter draft is added only where the vacancy does not forbid AI. Check the rules on the NATO site before you send anything.'],
  ['paused_captcha', 'Robot test', 'The site wants to see that a person is applying. Put them back in the queue when you can watch the browser: the worker waits for you to solve the test.'],
  ['paused_login', 'Login needed', 'Sign in or create an account on the site. After signing in through the Login Browser you can also put the job back in the queue.'],
  ['paused_question', 'Your own answers', 'The form asks for something your profile does not have, or for your own writing. Write the answer under a job: it is saved for later forms too, and the job is tried again.'],
];

// The groups whose jobs can go back in the queue together (the site was the problem, not the job).
const REQUEUE = ['paused_login', 'paused_captcha'];

async function loadHuman() {
  const { jobs } = await api('/api/human');
  $('humanTotal').textContent = jobs.length || '';
  const sig = JSON.stringify(jobs.map((j) => [j.id, j.human_reason, j.prepared.length]));
  if (sig === state.humanSig) return;
  state.humanSig = sig; state.human = jobs;
  const open = new Set([...document.querySelectorAll('#human details[open]')].map((d) => d.dataset.id));
  $('human').innerHTML = HUMAN.map(([reason, title, help]) => {
    const group = jobs.filter((j) => j.human_reason === reason);
    if (!group.length) return '';
    if (reason === 'nato') group.sort((a, b) => (a.closes || '9').localeCompare(b.closes || '9'));
    // After signing in (or when you can watch the browser) the whole group can go back at once.
    const all = REQUEUE.includes(reason) ? `<div class="actions"><button data-act="humanQueueAll" data-reason="${reason}">Put all ${group.length} back in queue</button></div>` : '';
    return `<section><h2>${title} <span class="count">${group.length}</span></h2><p class="meta">${help}</p>${all}${group.map((j) => humanHtml(j, open)).join('')}</section>`;
  }).join('') || '<p class="empty">Nothing to do. When a form needs a login, a robot test or your own words, the job waits here for you.</p>';
}

/** The right-hand note on a row: the match, or for NATO whether it is prepared and when it closes. */
function humanSide(j) {
  if (j.human_reason !== 'nato') return `Match ${j.score}`;
  const closes = j.closes ? `, closes ${new Date(`${j.closes}T12:00`).toLocaleDateString([], { day: 'numeric', month: 'short' })}` : '';
  return `${j.prepared ? 'Prepared' : 'Not prepared yet'}${closes}`;
}

function humanHtml(j, open) {
  const url = safeUrl(j.url), nato = j.human_reason === 'nato';
  const btn = (act, label, cls = '') => `<button class="${cls}" data-act="${act}" data-id="${j.id}">${label}</button>`;
  const natoBtn = !nato ? '' : !j.prepared ? btn('humanPrepare', 'Prepare now') : /^MOTIVATION LETTER/m.test(j.prepared) ? btn('humanCopy', 'Copy letter') : '';
  return `<details data-id="${j.id}" ${open.has(String(j.id)) ? 'open' : ''}>
    <summary>${CHEV}<span><strong>${esc(j.title)}</strong> <span class="meta">${esc(j.company)}, ${esc(j.location || j.region)}</span></span><span class="meta nowrap">${esc(humanSide(j))}</span></summary>
    <div class="body">${j.human_detail ? `<p class="prose">${esc(j.human_detail)}</p>` : ''}
      ${j.prepared ? `<p class="prose box">${esc(j.prepared)}</p>` : ''}
      ${j.human_reason === 'paused_question' && j.human_detail ? `<label>Your answer<textarea rows="3" data-answer="${j.id}" maxlength="4000"></textarea></label>
        <div class="actions">${btn('humanAnswer', 'Save answer and try again', 'primary')}</div>` : ''}
      <p class="meta">CV: ${esc(file(j.cv_path))}</p>
      <div class="actions">${btn('humanApplied', 'I applied', 'primary')}
        ${url ? `<a class="button" href="${esc(url)}" target="_blank" rel="noopener">Open application</a>` : ''}
        <a class="button" href="/api/cv/view?path=${esc(encodeURIComponent(j.cv_path))}" target="_blank" rel="noopener">View CV</a>
        ${btn('humanCv', 'Copy CV path')}${natoBtn}
        ${j.human_reason === 'paused_login' ? btn('humanQueue', 'Put back in queue') : ''}
        ${btn('humanRemove', 'Remove')}</div></div></details>`;
}
const humanJob = (el) => state.human.find((j) => j.id === Number(el.dataset.id));
async function humanStatus(el, status, text) {
  await api(`/api/jobs/${el.dataset.id}/update`, { status });
  toast(text); await loadHuman(); await refresh();
}

// ---------- Jobs ----------
async function loadJobs() {
  const seq = ++state.loadSeq;
  const params = new URLSearchParams(new FormData($('filters')));
  params.set('limit', '250');
  const data = await api(`/api/jobs?${params}`);
  if (seq !== state.loadSeq) return; // a newer search already answered
  state.jobs = data.jobs;
  renderJobs();
}

function renderJobs() {
  $('jobList').innerHTML = state.jobs.map((j) => `
    <button class="job" data-act="job" data-id="${j.id}" ${state.job?.id === j.id ? 'aria-current="true"' : ''}>
      <b class="${j.score >= 65 ? 'hi' : ''}">${j.score}</b>
      <span><strong>${esc(j.title)}</strong><span class="meta">${esc(j.company)}, ${esc(j.location || j.region)}${j.status !== 'new' ? ` ${jobBadge(j.status)}` : ''}</span></span>
    </button>`).join('') || '<p class="empty">No jobs match. Lower the score, change the filters or press Find new jobs.</p>';
}

async function openJob(id) {
  const seq = ++state.jobSeq;
  const { job } = await api(`/api/jobs/${id}`);
  if (seq !== state.jobSeq) return;
  state.job = job;
  renderJobs(); renderDetail();
}

/** The CV list for one job: its best match first, then every CV in the profile. */
function cvOptions(job) {
  const p = state.meta.profile;
  const paths = new Set([p.master_cv, ...Object.values(p.cvs || {}).flatMap((t) => Object.values(t || {}))].filter(Boolean));
  const pick = state.picks[job.id];
  return `<option value="">${esc(file(job.cv_path))} (best match)</option>`
    + [...paths].map((x) => `<option value="${esc(x)}" ${x === pick ? 'selected' : ''}>${esc(file(x))}</option>`).join('');
}

/** A result box written by the AI engine, if there is one. */
const aiBox = (text) => (text ? `<p class="prose box">${esc(text)}</p>` : '');

function renderDetail() {
  const j = state.job, url = safeUrl(j.url), canApply = url && j.status !== 'applied';
  const set = (s, label) => `<button data-act="status" data-status="${s}" ${j.status === s ? 'disabled' : ''}>${label}</button>`;
  $('jobDetail').innerHTML = `
    <header class="detail-head">
      <h1>${esc(j.title)}</h1>
      <p class="meta"><span>${esc(j.company)}, ${esc(j.location || j.region)}</span>${badge(`Match ${j.score} of 100`, j.score >= 65 ? 'sent' : '')}${jobBadge(j.status)}</p>
    </header>
    <div class="actions"><div class="status-set" role="group" aria-label="Set status">${set('shortlisted', 'Shortlist')}${set('applied', 'Mark applied')}${set('interview', 'Interview')}${set('offer', 'Offer')}${set('rejected', 'Rejected')}${set('skipped', 'Skip')}</div>
      ${url ? `<a href="${esc(url)}" target="_blank" rel="noopener">Open job page</a>` : ''}</div>
    <section class="box"><h2>Apply</h2>
      <div class="actions"><select id="cvPick" aria-label="CV to send">${cvOptions(j)}</select><button data-act="cv">View CV</button></div>
      <div class="actions"><button class="primary" data-act="apply" data-mode="auto_submit" ${canApply ? '' : 'disabled'}>Apply now</button>
      <button data-act="apply" data-mode="draft_and_pause" ${canApply ? '' : 'disabled'}>Fill in, let me review</button></div>
      ${url ? '' : '<p class="meta">This job has no link, so it cannot be applied to automatically.</p>'}
    </section>
    <section><h2>CV for this job</h2><p class="meta">Compares the CV with this job and suggests edits. It does not change the file.</p>
      <div class="actions"><button data-act="cvAdvice">Suggest CV changes</button></div>${aiBox(j.cv_advice)}</section>
    <section><h2>Why it matches</h2><p>${esc((j.reasons || []).join('. ') || 'No reasons recorded.')}</p>
      <div class="actions"><button data-act="analyze">Analyze fit</button></div>${aiBox(j.claude_analysis)}</section>
    <section><h2>Draft an answer</h2>
      <textarea id="question" rows="2" placeholder="Paste a question from the form, or leave empty for a cover note" aria-label="Question"></textarea>
      <div class="actions"><select id="lang" aria-label="Language"><option>English</option><option>Turkish</option></select><button data-act="draft">Write draft</button>
      ${j.claude_draft ? '<button data-act="copyDraft">Copy draft</button>' : ''}</div>${aiBox(j.claude_draft)}</section>
    <section><h2>Notes</h2><textarea id="notes" rows="3" aria-label="Notes">${esc(j.notes)}</textarea>
      <div class="actions"><button data-act="notes">Save notes</button></div></section>
    <section><h2>Job description</h2><p class="prose">${esc(j.description || 'No description saved.')}</p></section>`;
}

// ---------- Copy answers dialog ----------
function renderAnswers() {
  const { qa_bank: qa, companies } = state.meta;
  const row = (label, value) => `<div class="answer"><div><div class="meta">${esc(label)}</div>${esc(value)}</div><button data-act="copy" data-text="${esc(value)}">Copy</button></div>`;
  $('answers').innerHTML = `<h3>Profile</h3>${qa.quick_fields.map((x) => row(x.label, x.value)).join('')}
    <h3>Common questions</h3>${qa.standard_answers.map((x) => row(x.label, x.value)).join('')}
    ${(qa.learned_answers || []).length ? `<h3>Answers you gave</h3>${qa.learned_answers.map((x) => row(x.question, x.answer)).join('')}` : ''}
    <h3>Sites to check by hand</h3>${(companies.manual_portals || []).filter((p) => safeUrl(p.url)).map((p) => `<div class="answer"><a href="${esc(p.url)}" target="_blank" rel="noopener">${esc(p.name)}</a></div>`).join('')}`;
}

// ---------- Actions: one per data-act value ----------
const VIEWS = ['autopilot', 'human', 'replies', 'jobs', 'pages', 'about'];
const actions = {
  // Navigation and page tools
  view(el) {
    const { view } = el.dataset;
    for (const name of VIEWS) $(`${name}View`).hidden = name !== view;
    document.querySelectorAll('.tabs button').forEach((b) => b.toggleAttribute('aria-current', b === el));
    if (view === 'human') return loadHuman();
    if (view === 'replies') return loadReplies();
    if (view === 'pages') return loadPages();
    if (view === 'about') return loadAbout();
    if (view === 'jobs') return loadJobs();
  },
  theme() { applyTheme(THEMES[(THEMES.indexOf(currentTheme()) + 1) % THEMES.length]); },
  /** Sidebar engine button: open Auto-Apply and put the focus on the engine picker. */
  engine() {
    actions.view(document.querySelector('.tabs [data-view=autopilot]'));
    const field = $('engineField');
    field.scrollIntoView({ block: 'center', behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
    (field.querySelector('input:checked') || field.querySelector('input')).focus({ preventScroll: true });
  },
  async open(el) {
    if (el.dataset.dialog === 'answersDialog') { state.meta = await api('/api/meta'); renderAnswers(); }
    $(el.dataset.dialog).showModal();
  },
  close(el) { el.closest('dialog').close(); },
  async login() { await api('/api/auto/login-browser', {}); toast('Sign in on every tab of the new window (LinkedIn, Kariyer.net, Indeed, Gmail, Baykar and the sites you picked), then close it.'); },

  // Auto-Apply
  async power(el) {
    if (el.dataset.on) {
      const force = Boolean(el.dataset.force);
      await api('/api/auto/autopilot', { enabled: false, force });
      toast(force ? 'Stopped.' : 'Turned off. An application in progress will finish first.');
    } else {
      const st = state.status;
      const ok = await confirmThen('Turn on auto-apply?',
        `It will send up to ${st.max_per_day} real applications a day in your name without asking first, until you turn it off. It also accepts privacy notices that a form requires.`, 'Turn on');
      if (!ok) return;
      await api('/api/auto/autopilot', { enabled: true });
    }
    await refresh();
  },
  /** A button on a Needs you card: resume, mark_applied or skip. */
  async run(el) {
    const id = el.dataset.run, act = el.dataset.do;
    const answer = $(`answer${id}`)?.value.trim() || '';
    if (act === 'resume' && $(`answer${id}`) && !answer) { $(`answer${id}`).focus(); throw new Error('Type an answer first.'); }
    const res = await api('/api/auto/resume', {
      run_id: Number(id), action: act, human_answer: answer, save_to_qa: $(`save${id}`)?.checked ?? true, mode_override: el.dataset.mode || '',
    });
    delete state.drafts[id];
    toast(act === 'skip' ? 'Job skipped.' : act === 'mark_applied' ? 'Marked as applied.' : res.queued ? 'Queued. It runs next.' : 'Started.');
    await refresh();
  },
  async clear() {
    if (!await confirmThen('Clear history?', 'This deletes the records and screenshots of finished applications. Jobs stay marked as applied, and items under Needs you stay.', 'Clear history')) return;
    const { removed } = await api('/api/auto/clear-history', {});
    toast(`Removed ${removed} ${removed === 1 ? 'record' : 'records'}.`);
    await refresh();
  },
  shot(el) { $('shotImg').src = shotUrl(el.dataset.path); $('shotDialog').showModal(); },
  /** The jobs the next rounds would pick, scored with today's rules. Nothing is sent. */
  async preview() {
    const { jobs } = await api('/api/auto/preview?limit=20');
    $('upNext').innerHTML = jobs.length
      ? jobs.map((j) => `<details class="run"><summary>${CHEV}<span class="who"><strong>${esc(j.company)}</strong>${esc(j.title)}</span>${badge(String(j.score), '')}<span class="when">${esc(j.location)}</span></summary>
        <div class="body"><p class="meta">${esc((Array.isArray(j.reasons) ? j.reasons : []).join(' · '))}</p></div></details>`).join('')
      : '<p class="meta">No job qualifies under these settings.</p>';
  },

  // Apply yourself
  humanCv(el) { return copy(humanJob(el).cv_path); },
  humanCopy(el) {
    const letter = humanJob(el).prepared.match(/MOTIVATION LETTER\s*([\s\S]*?)\s*(?:REQUIREMENTS\s*\n|$)/);
    return copy(letter ? letter[1] : humanJob(el).prepared);
  },
  async humanPrepare(el) { await api(`/api/jobs/${el.dataset.id}/prepare`, {}); toast('Prepared.'); await loadHuman(); },
  humanApplied(el) { return humanStatus(el, 'applied', 'Marked as applied.'); },
  humanQueue(el) { return humanStatus(el, 'new', 'Back in the queue.'); },
  async humanQueueAll(el) {
    const { count } = await api('/api/human/requeue', { reason: el.dataset.reason });
    toast(`${count} job${count === 1 ? '' : 's'} back in the queue.`); await loadHuman(); await refresh();
  },
  async humanAnswer(el) {
    const answer = document.querySelector(`textarea[data-answer="${el.dataset.id}"]`).value.trim();
    if (!answer) throw new Error('Write your answer first.');
    await api('/api/human/answer', { job_id: Number(el.dataset.id), answer });
    toast('Answer saved. The job is back in the queue.'); await loadHuman(); await refresh();
  },
  humanRemove(el) { return humanStatus(el, 'skipped', 'Removed.'); },

  // About you
  aboutAdd(el) {
    const list = el.dataset.list, box = $('about').querySelector(`div[data-list=${list}]`);
    box.insertAdjacentHTML('beforeend', list === 'education' ? itemHtml.education() : list === 'learned_answers' ? itemHtml.answer(list) : itemHtml.text(list));
    box.lastElementChild.querySelector('input, textarea').focus(); aboutChanged();
  },
  aboutRemove(el) { el.closest('.item').remove(); aboutChanged(); },
  async aboutRead() {
    const path = $('about').elements.master_cv.value;
    if (!path) throw new Error('Add a CV first.');
    const now = collectAbout();
    if (now.experience_summary.some((x) => x.trim()) && !await confirmThen('Replace what is on this page?', 'Details, education, work experience, projects and certificates are replaced with what the CV says. Nothing is saved until you press Save.', 'Replace')) return;
    toast('Reading the CV. This takes up to a minute.');
    const { found } = await api('/api/profile/read-cv', { path });
    const { cv_files } = state.about, current = collectAbout();
    const identity = { ...current.identity, ...Object.fromEntries(Object.entries(found.identity).filter(([, v]) => v)) };
    renderAbout({ ...current, ...found, identity, cv_files });
    aboutChanged(); toast('Filled in from the CV. Check every line, then save.');
  },
  async siteCheck(el) {
    await api('/api/profile/sites/check', { site: el.dataset.site });
    toast('Started. It only reads your profile.'); await loadSites();
  },
  async siteFill(el) {
    const { site } = el.dataset, box = el.closest('.site');
    const changes = [...box.querySelectorAll('[data-change]:checked')].map((c) => ({ id: Number(c.dataset.change), new: box.querySelector(`[data-new="${c.dataset.change}"]`).value }));
    if (!changes.length) throw new Error('Select at least one change.');
    if (!await confirmThen(`Change your ${SITE_NAMES[site]} profile?`, `This saves ${changes.length} ${changes.length === 1 ? 'change' : 'changes'} on your real profile, where recruiters can see them.`, 'Fill in')) return;
    await api('/api/profile/sites/fill', { site, changes });
    toast('Started.'); await loadSites();
  },

  // Career pages
  async pageRead(el) { await api('/api/career-pages/read', { url: el.dataset.url }); toast('Started.'); await loadPages(); },
  async pageRemove(el) {
    if (!await confirmThen('Remove this career page?', 'Auto-apply stops looking at it. Jobs already found stay in your list.', 'Remove')) return;
    await api('/api/career-pages/remove', { url: el.dataset.url }); await loadPages();
  },

  // Jobs
  async harvest() {
    const d = await api('/api/harvest', { mode: $('harvestMode').value });
    toast(`Found ${d.inserted} new jobs.`); await loadJobs(); await refresh();
  },
  job(el) { return openJob(Number(el.dataset.id)); },
  async status(el) {
    await api(`/api/jobs/${state.job.id}/update`, { status: el.dataset.status });
    await openJob(state.job.id); await loadJobs();
  },
  async notes() { const { job } = await api(`/api/jobs/${state.job.id}/update`, { notes: $('notes').value }); state.job = job; toast('Notes saved.'); },
  cv() { window.open(`/api/cv/view?path=${encodeURIComponent($('cvPick').value || state.job.cv_path)}`, '_blank', 'noopener'); },
  async apply(el) {
    const send = el.dataset.mode === 'auto_submit', job = state.job;
    if (send && !await confirmThen(`Apply to ${job.company}?`, `This sends a real application for ${job.title}.`, 'Apply now')) return;
    const res = await api('/api/auto/apply-one', { job_id: job.id, mode: el.dataset.mode, cv_override: $('cvPick')?.value || '', engine: 'playwright_mcp' });
    toast(res.queued ? 'Queued. It runs next.' : 'Started. Follow it under Auto-Apply.'); await refresh();
  },
  cvAdvice() { return writeWithClaude('cv-advice', { cv: $('cvPick').value }); },
  analyze() { return writeWithClaude('analyze', {}); },
  draft() { return writeWithClaude('draft', { question: $('question').value.trim(), language: $('lang').value }); },
  copyDraft() { return copy(state.job.claude_draft); },
  copy(el) { return copy(el.dataset.text); },
};

/** Ask the AI engine for a text about the open job, then redraw without losing what was typed. */
async function writeWithClaude(kind, body) {
  const id = state.job.id;
  const { job } = await api(`/api/jobs/${id}/${kind}`, body);
  if (state.job.id !== id) return; // another job was opened meanwhile
  const keep = { notes: $('notes').value, question: $('question').value, lang: $('lang').value };
  state.job = job; renderDetail();
  $('notes').value = keep.notes; $('question').value = keep.question; $('lang').value = keep.lang;
}
async function copy(text) { await navigator.clipboard.writeText(text); toast('Copied.'); }

/** Run an action with its button disabled; slow ones say "Working". Errors become a toast. */
async function guarded(el, fn) {
  const label = el?.tagName === 'BUTTON' && !el.querySelector('*') ? el.textContent : null;
  if (el) el.disabled = true;
  const slow = setTimeout(() => { if (label) el.textContent = 'Working'; }, 600);
  try { await fn(); } catch (err) { toast(err.message); } finally {
    clearTimeout(slow);
    if (el) { el.disabled = false; if (label && el.textContent === 'Working') el.textContent = label; }
  }
}

// ---------- Events ----------
document.addEventListener('click', (e) => {
  const el = e.target.closest('[data-act]');
  if (el) guarded(el, () => actions[el.dataset.act](el));
});
document.addEventListener('input', (e) => {
  if (e.target.dataset.draft) state.drafts[e.target.dataset.draft] = e.target.value;
  if (e.target.form === $('settings') && e.target.name !== 'ai_engine') state.settingsDirty = true;
  if (e.target.form === $('about') && e.target.id !== 'cvFile') aboutChanged();
});
document.addEventListener('change', (e) => {
  const { reply } = e.target.dataset;
  if (e.target.id === 'cvPick') state.picks[state.job.id] = e.target.value;
  if (e.target.id === 'cvFile') guarded(null, () => uploadCv(e.target));
  if (e.target.name === 'ai_engine' && e.target.form === $('settings')) guarded(null, saveEngine);
  if (reply) saveReply(reply, { status: e.target.value });
});
// Date fields fire "change" while the time is still being typed, so this waits until the field is left.
document.addEventListener('focusout', (e) => {
  const id = e.target.dataset?.interview;
  if (id && e.target.value !== e.target.defaultValue) { e.target.defaultValue = e.target.value; saveReply(id, { interview_at: e.target.value }); }
});
function saveReply(id, change) {
  return guarded(null, async () => { await api(`/api/jobs/${id}/update`, change); toast('Saved.'); await loadReplies(); await refresh(); });
}
window.addEventListener('beforeunload', (e) => { if (state.aboutDirty) e.preventDefault(); });

$('about').addEventListener('submit', (e) => {
  e.preventDefault();
  guarded(e.submitter, async () => {
    state.about = await api('/api/profile', collectAbout());
    renderAbout(state.about); state.meta = await api('/api/meta');
    toast(state.about.problem || 'Saved. New applications use these details.'); await refresh();
  });
});
$('filters').addEventListener('input', (e) => {
  if (e.target.id === 'harvestMode') return;
  $('scoreOut').textContent = $('filters').elements.min_score.value;
  clearTimeout(loadJobs.t); loadJobs.t = setTimeout(() => guarded(null, loadJobs), 200);
});
$('filters').addEventListener('submit', (e) => e.preventDefault());
$('settings').addEventListener('submit', (e) => {
  e.preventDefault();
  guarded(e.submitter, async () => {
    const f = e.target.elements;
    const on = [...f.source].filter((b) => b.checked).map((b) => b.value);
    if (!on.length) throw new Error('Choose at least one source.');
    const sites = [...f.site].filter((b) => b.checked).map((b) => b.value);
    // Every standard source and no extra site is saved as "all" ([]); an extra site needs the full list.
    const all = on.length === SOURCES.length + 1 && !sites.length;
    await api('/api/auto/autopilot', { settings: {
      region: f.region.value, min_score: f.min_score.value, kariyer_min_score: f.kariyer_min_score.value, max_per_day: f.max_per_day.value, max_per_company: f.max_per_company.value, interval_minutes: f.interval_minutes.value,
      sources: all ? [] : [...on.flatMap((s) => (s === 'other' ? OTHER : [s])), ...sites], only_shortlisted: f.only_shortlisted.checked, discover: f.discover.checked, prepare_nato: f.prepare_nato.checked, easy_apply_first: f.easy_apply_first.checked,
    } });
    await api('/api/settings/engine', { ai_engine: f.ai_engine.value, agy_model: f.agy_model.value });
    state.settingsDirty = false; toast('Settings saved.'); await refresh();
  });
});
$('pageForm').addEventListener('submit', (e) => {
  e.preventDefault();
  guarded(e.submitter, async () => {
    const f = e.target.elements;
    const res = await api('/api/career-pages', { url: f.url.value, apply_all: f.apply_all.checked });
    f.url.value = ''; toast(res.started ? 'Started. The jobs appear under Jobs.' : `Saved, but not read yet. ${res.note}`); await loadPages();
  });
});
$('addForm').addEventListener('submit', (e) => {
  e.preventDefault();
  guarded(e.submitter, async () => {
    const data = Object.fromEntries(new FormData(e.target));
    [data.region, data.tier] = data.tier.split('|');
    const { job } = await api('/api/jobs/manual', data);
    e.target.reset(); $('addDialog').close(); toast(`Added. Match ${job.score} of 100.`); await refresh();
    if (!$('jobsView').hidden) await loadJobs();
  });
});

// ---------- Start ----------
applyTheme(currentTheme());
guarded(null, async () => { state.meta = await api('/api/meta'); });
refresh();

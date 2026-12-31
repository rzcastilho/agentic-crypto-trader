// actrader dashboard script. Reads over GET and the event stream; its one write is the approval
// button, a guarded POST with the page's session token.
// Patches the server-rendered Instance view from the /events stream. Every write goes through
// textContent, setAttribute or createElementNS; nothing here builds markup from text.
(function () {
  'use strict';

  var RECORD_ID = /^[0-9a-f-]{36}$/;
  var SILENCE_MS = 5000;
  var lastMessage = Date.now();
  var lastMessageAt = null;
  var source = null;
  var stopped = false;
  // Server clock minus browser clock, from the page's `data-server-now` (research D14): the
  // countdown follows the server's time, not a browser clock that may be skewed.
  var serverOffset = 0;

  function el(tag, text, cls) {
    var node = document.createElement(tag);
    if (text !== undefined && text !== null) { node.textContent = String(text); }
    if (cls) { node.className = cls; }
    return node;
  }

  function svg(tag, attrs, text) {
    var node = document.createElementNS(svgNamespace(), tag);
    Object.keys(attrs || {}).forEach(function (k) { node.setAttribute(k, String(attrs[k])); });
    if (text !== undefined) { node.textContent = String(text); }
    return node;
  }

  // The namespace of the server-rendered <svg>, so no URL literal is needed here.
  function svgNamespace() {
    var root = document.getElementById('chart-svg');
    return root.namespaceURI;
  }

  function setField(name, value) {
    var nodes = document.querySelectorAll('[data-field="' + name + '"]');
    for (var i = 0; i < nodes.length; i++) { nodes[i].textContent = value === null || value === undefined ? '' : String(value); }
  }

  function fieldText(name) {
    var node = document.querySelector('[data-field="' + name + '"]');
    return node ? node.textContent : '';
  }

  // A record link is only ever built from an id that looks like one.
  function recordHref(path) {
    if (!path) { return null; }
    var parts = String(path).split('?');
    if (!RECORD_ID.test(parts[0])) { return null; }
    var href = '/records/' + parts[0];
    if (parts[1]) {
      var query = new URLSearchParams(parts[1]);
      var rule = query.get('rule');
      if (query.get('highlight') === 'exit' && rule && /^[a-z_]+$/.test(rule)) {
        href += '?highlight=exit&rule=' + rule;
      }
    }
    return href;
  }

  function linkTo(path, label) {
    var href = recordHref(path);
    if (!href) { return null; }
    var a = el('a', label);
    a.setAttribute('href', href);
    return a;
  }

  function dataState(state) {
    var c = state.connection;
    return c.stale ? 'STALE: ' + c.stale_reasons.join('; ') : 'fresh';
  }

  function applyHeader(state) {
    var h = state.header;
    setField('exchange', h.exchange);
    setField('pair', h.pair);
    setField('interval', h.interval);
    setField('mode', h.mode);
    setField('simulated', h.simulated_label);
    setField('state', h.state);
    setField('last-market-data', state.connection.last_market_data_at || 'no data yet');
    setField('data-state', dataState(state));
    var header = document.getElementById('instance-header');
    if (header) {
      header.classList.toggle('stale', state.connection.stale);
      header.classList.toggle('fresh', !state.connection.stale);
    }
  }

  var POSITION_FIELDS = [
    ['quantity', 'quantity'], ['average-entry', 'average_entry'], ['current-value', 'current_value'],
    ['unrealized', 'unrealized'], ['unrealized-pct', 'unrealized_pct'], ['stop', 'stop'],
    ['target', 'target'], ['distance-to-stop', 'distance_to_stop'],
    ['distance-to-stop-pct', 'distance_to_stop_pct'], ['distance-to-target', 'distance_to_target'],
    ['distance-to-target-pct', 'distance_to_target_pct'], ['valued-at', 'valued_at']
  ];

  function applyPosition(state) {
    var section = document.getElementById('position');
    if (!section) { return; }
    var p = state.position;
    var open = p.status === 'open';
    var shownOpen = !!section.querySelector('[data-field="quantity"]');
    if (open !== shownOpen) {
      // The shape changed: rebuild the panel from the state.
      var title = section.querySelector('h2');
      section.replaceChildren();
      if (title) { section.appendChild(title); }
      if (!open) {
        var none = el('p', p.text);
        none.setAttribute('data-field', 'no-position');
        section.appendChild(none);
      } else {
        var table = el('table');
        POSITION_FIELDS.forEach(function (pair) {
          var tr = el('tr');
          var th = el('th', pair[0]);
          th.setAttribute('scope', 'row');
          var td = el('td');
          var span = el('span');
          span.setAttribute('data-field', pair[0]);
          td.appendChild(span);
          tr.appendChild(th);
          tr.appendChild(td);
          table.appendChild(tr);
        });
        section.appendChild(table);
      }
    }
    if (open) {
      POSITION_FIELDS.forEach(function (pair) {
        var v = p[pair[1]];
        setField(pair[0], v === null || v === undefined ? 'none' : v);
      });
    } else {
      setField('no-position', p.text);
    }
  }

  function applyOrders(state) {
    var section = document.getElementById('orders');
    if (!section) { return; }
    var title = section.querySelector('h2');
    section.replaceChildren();
    if (title) { section.appendChild(title); }
    if (!state.orders.length) {
      section.appendChild(el('p', 'There are no open orders.'));
      return;
    }
    var table = el('table');
    var body = el('tbody');
    state.orders.forEach(function (o) {
      var tr = el('tr');
      tr.setAttribute('data-order-id', o.order_id);
      [o.purpose, o.side, o.price, o.quantity, o.filled_quantity, o.status].forEach(function (v) {
        tr.appendChild(el('td', v));
      });
      body.appendChild(tr);
    });
    table.appendChild(body);
    section.appendChild(table);
  }

  function applyCapital(state) {
    var c = state.capital;
    setField('allocation', c.allocation);
    setField('free-cash', c.free_cash);
    setField('reserved-cash', c.reserved_cash);
    setField('equity', c.equity);
    setField('result-today', c.result_today);
  }

  function applyTrades(state) {
    var section = document.getElementById('trades');
    if (!section) { return; }
    // Only the first page follows the live feed; another page stays as the server rendered it.
    if (state.trades.page !== currentPage()) { return; }
    var title = section.querySelector('h2');
    section.replaceChildren();
    if (title) { section.appendChild(title); }
    var t = state.trades;
    if (!t.rows.length) {
      section.appendChild(el('p', 'No trades yet.'));
      return;
    }
    var table = el('table');
    var body = el('tbody');
    t.rows.forEach(function (r) {
      var tr = el('tr');
      tr.setAttribute('data-position-id', r.position_id);
      [r.status, r.entry_time, r.exit_time || '—', r.result || 'open'].forEach(function (v) {
        tr.appendChild(el('td', v));
      });
      var links = el('td');
      var entry = linkTo(r.entry_record, 'entry');
      var exit = linkTo(r.exit_record, 'exit');
      if (entry) { links.appendChild(entry); links.appendChild(document.createTextNode(' ')); }
      if (exit) { links.appendChild(exit); }
      tr.appendChild(links);
      body.appendChild(tr);
    });
    table.appendChild(body);
    section.appendChild(table);
    var paging = el('p', 'Page ' + t.page + ' of ' + t.total + ' trades.', 'paging');
    if (t.newer) { paging.appendChild(pageLink(t.newer, 'newer')); }
    if (t.older) { paging.appendChild(pageLink(t.older, 'older')); }
    section.appendChild(paging);
  }

  function pageLink(n, label) {
    var a = el('a', label);
    a.setAttribute('href', '/?trades_page=' + String(parseInt(n, 10)));
    return a;
  }

  function currentPage() {
    var n = parseInt(new URLSearchParams(window.location.search).get('trades_page') || '1', 10);
    return n >= 1 ? n : 1;
  }

  function applyChart(state) {
    var root = document.getElementById('chart-svg');
    if (!root || !state.chart.window) { return; }
    var chart = state.chart;
    var keep = root.querySelector('title');
    root.replaceChildren();
    if (keep) { root.appendChild(keep); }
    var axis = svg('g', { 'class': 'axis' });
    chart.axis.prices.forEach(function (t) {
      axis.appendChild(svg('text', { x: chart.width - 60, y: t.pos + 4, 'class': 'tick' }, t.text));
    });
    chart.axis.times.forEach(function (t) {
      axis.appendChild(svg('text', { x: t.pos, y: chart.height - 6, 'class': 'tick' }, t.text));
    });
    root.appendChild(axis);
    var candles = svg('g', { 'class': 'candles' });
    chart.candles.forEach(function (c) {
      var g = svg('g', { 'class': 'candle ' + (c.up ? 'up' : 'down') });
      var mid = c.x + Math.floor(c.w / 2);
      g.appendChild(svg('line', { x1: mid, x2: mid, y1: c.high_y, y2: c.low_y }));
      g.appendChild(svg('rect', {
        x: c.x, y: Math.min(c.open_y, c.close_y), width: c.w,
        height: Math.max(1, Math.abs(c.close_y - c.open_y))
      }));
      candles.appendChild(g);
    });
    root.appendChild(candles);
    var lines = svg('g', { 'class': 'lines' });
    chart.lines.forEach(function (l) {
      var g = svg('g', { 'class': 'price-line ' + l.kind });
      g.appendChild(svg('line', { x1: 4, x2: chart.width - 64, y1: l.y, y2: l.y }));
      g.appendChild(svg('text', { x: 6, y: l.y - 3 }, l.label));
      lines.appendChild(g);
    });
    root.appendChild(lines);
    var markers = svg('g', { 'class': 'markers' });
    chart.markers.forEach(function (group) {
      group.items.forEach(function (m, i) {
        var path = m.record ? m.record + (m.highlight_rule ? '?highlight=exit&rule=' + m.highlight_rule : '') : null;
        var href = recordHref(path);
        var node = href ? svg('a', { 'class': 'marker', 'data-kind': m.kind, href: href, tabindex: 0 })
                        : svg('g', { 'class': 'marker', 'data-kind': m.kind });
        node.appendChild(svg('circle', { cx: group.x, cy: group.y + i * 12, r: 5 }));
        node.appendChild(svg('title', {}, m.label));
        markers.appendChild(node);
      });
    });
    root.appendChild(markers);
  }

  var RULE_NAME = /^[a-z_-]+$/;
  var FEED_MAX = 200;
  var feedPaused = false;
  var feedHeld = [];

  // Halt banners: one div per halt in force, said in words, with the reassurance that exits work.
  function applyHalts(state) {
    var section = document.getElementById('halts');
    if (!section) { return; }
    section.replaceChildren();
    section.hidden = !state.halts.length;
    state.halts.forEach(function (h) {
      var div = el('div', null, 'halt');
      div.setAttribute('data-rule', RULE_NAME.test(h.rule) ? h.rule : 'unknown');
      div.appendChild(el('strong', 'Halted: ' + h.cause + '.'));
      div.appendChild(document.createTextNode(
        ' Measured ' + h.measured + ' against ' + h.limit + ', since ' + h.since +
        '. Resumes: ' + h.resume + '. Exits and protective stops keep working.'));
      section.appendChild(div);
    });
  }

  // The halt and kill banner (feature 010): why the Instance is Halted or Killed, what it measures
  // now and what resumes it. Text nodes only; hidden in every other state.
  function renderBanner(state) {
    var section = document.getElementById('banner');
    if (!section) { return; }
    section.replaceChildren();
    var b = state.banner;
    section.hidden = !b;
    if (!b) { return; }
    b.halts.forEach(function (h) {
      var div = el('div', null, 'banner-halt');
      div.setAttribute('data-rule', RULE_NAME.test(h.rule_id) ? h.rule_id : 'unknown');
      div.appendChild(el('strong', h.rule_name + '.'));
      div.appendChild(document.createTextNode(
        ' Measured ' + h.measured + ' % against a limit of ' + h.limit + ' %, tripped ' +
        h.tripped_at + '. ' + h.resume_condition.text));
      section.appendChild(div);
    });
    if (b.killed) {
      var k = el('div', null, 'banner-killed');
      k.appendChild(el('strong', 'Killed'));
      k.appendChild(document.createTextNode(
        ' (' + b.killed.choice + ') ' + b.killed.at + ', from ' + b.killed.origin +
        '. Flatten: ' + b.killed.flatten + '.'));
      section.appendChild(k);
    }
  }

  // The Operator Action history, newest first; text nodes only.
  function applyOperatorActions(state) {
    var list = document.getElementById('operator-actions-list');
    if (!list) { return; }
    list.replaceChildren();
    state.operator_actions.forEach(function (a) {
      var text = a.at + ' — ' + a.action_type + ' from ' + a.origin + ': ' + a.outcome +
        ' (' + a.state_before + ' → ' + a.state_after + ')' + (a.reason ? ' — ' + a.reason : '');
      var item = el('li');
      if (a.mark) { item.appendChild(el('strong', a.mark, 'action-mark')); item.appendChild(document.createTextNode(' ')); }
      item.appendChild(document.createTextNode(text));
      list.appendChild(item);
    });
  }

  // The drawdown resume dialog's section follows the banner; the button waits for a peak choice.
  function applyResumeDrawdown(state) {
    var section = document.getElementById('resume-drawdown');
    if (!section) { return; }
    var needed = !!state.banner && state.banner.halts.some(function (h) { return h.rule_id === 'instance-drawdown'; });
    section.hidden = !needed;
    var button = document.getElementById('resume-drawdown-button');
    if (button) { button.disabled = !needed || !peakChoice(); }
  }

  // The 30-day AI spend warning and the halt's resume section follow the state (feature 012).
  function applyAiSpend(state) {
    var warning = document.getElementById('spend-warning');
    if (warning) {
      warning.replaceChildren();
      var w = state.spend_warning;
      warning.hidden = !w;
      if (w) { warning.appendChild(el('strong', w.message)); }
    }
    var section = document.getElementById('resume-ai-spend');
    if (section) {
      var halt = (state.halts || []).filter(function (h) { return h.rule === 'ai_spend_30_day'; })[0];
      section.hidden = !halt;
      var measured = section.querySelector('[data-field="ai-spend-halt-measured"]');
      if (measured && halt) { measured.textContent = halt.measured; }
    }
  }

  // The AI availability banner, filled and emptied as the state changes; text nodes only.
  function applyAi(state) {
    var section = document.getElementById('ai-unavailable');
    if (!section) { return; }
    var ai = state.ai_unavailable;
    section.replaceChildren();
    section.hidden = !ai;
    if (!ai) { return; }
    var heading = ai.reason === 'unknown' ? 'AI availability unknown.' : 'AI unavailable.';
    section.appendChild(el('strong', heading));
    section.appendChild(document.createTextNode(
      ' ' + ai.detail + (ai.since ? ', since ' + ai.since : '') +
      '. Exits and protective stops keep working.'));
  }

  // Risk rows: bar width from the fraction, the status always in words.
  function applyRisk(state) {
    var rows = document.querySelectorAll('#risk tr[data-limit]');
    var byKey = {};
    state.risk.forEach(function (r) { byKey[r.key] = r; });
    for (var i = 0; i < rows.length; i++) {
      var tr = rows[i];
      var r = byKey[tr.getAttribute('data-limit')];
      if (!r) { continue; }
      tr.setAttribute('data-status', r.status);
      var cells = tr.querySelectorAll('td');
      if (cells.length < 5) { continue; }
      cells[0].textContent = r.limit;
      cells[1].textContent = r.measured === null ? '\u2014' : r.measured;
      var bar = cells[2].querySelector('.bar');
      if (bar) {
        bar.setAttribute('data-pct', String(r.fraction_pct));
        bar.value = r.fraction_pct;
      }
      var status = cells[3].querySelector('.status');
      if (status) {
        status.textContent = r.status_text;
        status.className = 'status ' + ({ well_inside: 'inside', close: 'close', tripped: 'tripped', not_measured: 'unmeasured' }[r.status] || '');
      }
      var scope = r.scope && r.scope.per_action;
      cells[4].replaceChildren();
      var link = scope && scope.record ? linkTo(String(scope.record).replace('/records/', ''), scope.at) : null;
      cells[4].appendChild(link || document.createTextNode('\u2014'));
    }
  }

  // Activity feed: newest first, bounded to the backlog capacity, pausable without losing events.
  function addActivity(event) {
    var list = document.getElementById('activity-list');
    if (!list) { return; }
    var li = el('li', null, 'activity ' + String(event.kind).replace(/[^a-z_]/g, ''));
    li.setAttribute('data-seq', String(parseInt(event.seq, 10) || 0));
    li.appendChild(el('time', event.at ? event.at.slice(11, 19) + ' UTC' : ''));
    li.appendChild(document.createTextNode(' ' + event.summary + ' '));
    var link = event.record ? linkTo(String(event.record).replace('/records/', ''), 'record') : null;
    if (link) { li.appendChild(link); }
    list.insertBefore(li, list.firstChild);
    while (list.children.length > FEED_MAX) { list.removeChild(list.lastChild); }
  }

  function onActivity(event) {
    var data = parse(event);
    if (!data) { return; }
    if (feedPaused) {
      feedHeld.push(data);
      if (feedHeld.length > FEED_MAX) { feedHeld.shift(); }
      return;
    }
    addActivity(data);
  }

  function toggleFeed() {
    var button = document.getElementById('feed-toggle');
    feedPaused = !feedPaused;
    if (button) {
      button.textContent = feedPaused ? 'Resume feed' : 'Pause feed';
      button.setAttribute('aria-pressed', feedPaused ? 'true' : 'false');
    }
    if (!feedPaused) {
      feedHeld.forEach(addActivity);
      feedHeld = [];
    }
  }

  // The Decision Record page shows one figure that stays live: the unrealized result of a
  // position that is still open.
  function applyRecord(state) {
    var p = state.position;
    if (p.status === 'open') { setField('live-unrealized', p.unrealized); }
  }

  function apply(state) {
    document.documentElement.setAttribute('data-version', String(state.version));
    applyHalts(state);
    renderBanner(state);
    applyOperatorActions(state);
    applyAi(state);
    if (document.getElementById('decision-record')) {
      applyRecord(state);
      return;
    }
    applyHeader(state);
    applyPosition(state);
    applyOrders(state);
    applyCapital(state);
    applyTrades(state);
    applyChart(state);
    applyRisk(state);
    applyFirstCycle(state);
    applyApproval(state);
    applyThreshold(state);
    applyKilled(state);
    applyManualControls(state);
    applyResumeKilled(state);
    applyResumeDrawdown(state);
    applyAiSpend(state);
  }

  // The banner says since when the shown state is stale; the figures say they are the last known
  // (CSS reads `data-last-known`); buttons and marker selection are off; links stay.
  function setDisconnected(disconnected, text) {
    var banner = document.getElementById('disconnected');
    window.setTimeout(lockThreshold, 0);
    window.setTimeout(lockSettings, 0);
    if (banner) {
      banner.hidden = !disconnected;
      if (disconnected) {
        banner.textContent = text || ('Live updates stopped \u2014 stale since ' + (lastMessageAt || 'unknown') + '; figures shown are the last known.');
      }
    }
    if (disconnected) {
      document.documentElement.setAttribute('data-last-known', 'true');
    } else {
      document.documentElement.removeAttribute('data-last-known');
    }
    var buttons = document.querySelectorAll('button');
    for (var i = 0; i < buttons.length; i++) { buttons[i].disabled = disconnected; }
    if (manualState) { applyManualControls(manualState); }
  }

  function formatLeft(ms) {
    var total = Math.max(0, Math.round(ms / 1000));
    var h = Math.floor(total / 3600);
    var m = Math.floor((total % 3600) / 60);
    var sec = total % 60;
    return (h ? h + 'h ' : '') + (h || m ? m + 'm ' : '') + sec + 's';
  }

  // First-cycle countdown: the target from the server, the clock anchored to the server's now.
  function tickCountdown() {
    var node = document.querySelector('[data-countdown-to]');
    var out = document.querySelector('[data-field="first-cycle-countdown"]');
    if (!node || !out) { return; }
    var target = Date.parse(node.getAttribute('data-countdown-to'));
    if (isNaN(target)) { return; }
    var left = target - (Date.now() + serverOffset);
    out.textContent = left > 0 ? 'in ' + formatLeft(left) : 'starting now';
  }

  function anchorServerClock() {
    var node = document.querySelector('[data-server-now]');
    var now = node ? Date.parse(node.getAttribute('data-server-now')) : NaN;
    if (!isNaN(now)) { serverOffset = now - Date.now(); }
  }

  // The first-cycle panel follows the state: a new time replaces the old one, and the panel goes
  // once a Decision Record exists.
  function applyFirstCycle(state) {
    var section = document.getElementById('first-cycle');
    if (!section) { return; }
    var first = state.first_cycle;
    if (!first) { section.hidden = true; return; }
    var at = section.querySelector('[data-countdown-to]');
    if (at && first.at) {
      at.setAttribute('data-countdown-to', first.at);
      at.setAttribute('data-server-now', first.server_now);
      at.textContent = first.at.replace('T', ' ').replace('Z', ' UTC');
      anchorServerClock();
    }
  }

  // The Approval Request waiting for the Operator (feature 009). Values go in through textContent;
  // the countdown follows the Instance's clock, not the browser's.
  var APPROVAL_FIELDS = [
    ['approval-pair', 'pair'], ['approval-side', 'side'], ['approval-quantity', 'quantity'],
    ['approval-order-value', 'order_value'], ['approval-reference-price', 'reference_price'],
    ['approval-entry-bound', 'entry_bound'], ['approval-stop', 'stop'],
    ['approval-max-loss', 'max_loss_quote'], ['approval-max-loss-pct', 'max_loss_pct_capital'],
    ['approval-rationale', 'rationale_short'], ['approval-tolerance', 'tolerance_pct']
  ];
  var approvalOffset = 0;

  // The requests that are no longer waiting, with what happened and what the system did.
  function applyApprovalHistory(state) {
    var list = document.getElementById('approval-history');
    if (!list || !state.approval_history) { return; }
    while (list.firstChild) { list.removeChild(list.firstChild); }
    if (!state.approval_history.length) {
      var none = document.createElement('li'); none.textContent = 'No request has been made.'; list.appendChild(none);
    }
    state.approval_history.forEach(function (row) {
      var item = document.createElement('li');
      item.setAttribute('data-request', row.request_id);
      item.setAttribute('data-status', row.status);
      item.textContent = (row.at || '') + ': ' + row.detail + (row.note ? ' \u2014 note: ' + row.note : '');
      list.appendChild(item);
    });
  }

  function applyApproval(state) {
    applyApprovalHistory(state);
    var section = document.getElementById('approval');
    if (!section) { return; }
    var a = state.approval;
    if (!a) { section.hidden = true; section.removeAttribute('data-request'); return; }
    section.hidden = false;
    section.setAttribute('data-request', a.request_id);
    section.setAttribute('data-expires-at', a.expires_at);
    var now = Date.parse(state.instance_now);
    if (!isNaN(now)) { approvalOffset = now - Date.now(); }
    APPROVAL_FIELDS.forEach(function (pair) { setField(pair[0], a[pair[1]]); });
    setField('approval-target', a.target || 'none');
    setField('approval-time-exit', a.time_exit ? a.time_exit + ' candles' : 'none');
    setField('approval-reward-to-risk', a.reward_to_risk || 'none');
    setField('approval-current-price', a.current_price || 'unknown');
    setField('approval-distance', a.distance_pct || 'unknown');
    setField('approval-concerns', a.concerns.length ? a.concerns.join('; ') : 'none');
    var base = String(a.pair).split('/')[0];
    var label = 'Approve: buy up to ' + a.quantity + ' ' + base + ' at no more than ' + a.entry_bound;
    setField('approval-base', String(a.pair).split('/')[0]);
    var labelNode = document.getElementById('approval-label');
    if (labelNode) { labelNode.textContent = label; }
    var button = document.getElementById('approve');
    if (button) { button.textContent = label; }
    var record = document.getElementById('approval-record');
    if (record && /^\/records\/[0-9a-f-]{36}$/.test(a.decision_record)) {
      record.setAttribute('href', a.decision_record);
    }
    applyApprovalControls(a);
    tickApproval();
  }

  function tickApproval() {
    var section = document.getElementById('approval');
    if (!section || section.hidden) { return; }
    var expires = Date.parse(section.getAttribute('data-expires-at'));
    if (isNaN(expires)) { return; }
    var left = expires - (Date.now() + approvalOffset);
    setField('approval-expires', left > 0 ? 'in ' + formatLeft(left) : 'expired');
    if (left <= 0) {
      // Past its expiry nothing can be approved or rejected: no control stays usable.
      ['approve', 'approve-reduced', 'reject'].forEach(function (id) {
        var b = document.getElementById(id);
        if (b) { b.disabled = true; }
      });
    }
  }

  function stepOf(quantity) {
    var parts = String(quantity).split('.');
    return parts.length > 1 && parts[1].length ? '0.' + new Array(parts[1].length).join('0') + '1' : '1';
  }

  function applyApprovalControls(a) {
    var reduced = document.getElementById('approval-reduced');
    if (!reduced) { return; }
    reduced.setAttribute('max', a.quantity);
    reduced.setAttribute('step', stepOf(a.quantity));
    reducedLabel();
  }

  function reducedLabel() {
    var section = document.getElementById('approval');
    var reduced = document.getElementById('approval-reduced');
    var button = document.getElementById('approve-reduced');
    if (!section || !reduced || !button) { return; }
    var value = reduced.value.trim();
    var base = String(fieldText('approval-pair')).split('/')[0];
    var bound = fieldText('approval-entry-bound');
    button.disabled = value === '';
    button.textContent = value === '' ? 'Approve a smaller quantity' :
      'Approve: buy up to ' + value + ' ' + base + (bound ? ' at no more than ' + bound : '');
  }

  function decide(route, payload) {
    var section = document.getElementById('approval');
    var meta = document.querySelector('meta[name="actrader-session"]');
    var result = document.getElementById('approval-result');
    if (!section || !meta || !section.getAttribute('data-request')) { return; }
    var buttons = ['approve', 'approve-reduced', 'reject'].map(function (id) { return document.getElementById(id); });
    buttons.forEach(function (b) { if (b) { b.disabled = true; } });
    function reenable() { buttons.forEach(function (b) { if (b) { b.disabled = false; } }); reducedLabel(); }
    fetch('/api/approval/' + encodeURIComponent(section.getAttribute('data-request')) + '/' + route, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Actrader-Session': meta.getAttribute('content') },
      body: JSON.stringify(payload)
    }).then(function (response) {
      return response.json().then(function (body) { return { ok: response.ok, body: body }; });
    }).then(function (outcome) {
      var b = outcome.body || {};
      if (!outcome.ok && b.error === 'already_resolved') {
        // Another action got there first: show its outcome and take the controls away (FR-023).
        ['approve', 'approve-reduced', 'reject', 'approval-reduced', 'approval-note'].forEach(function (id) {
          var control = document.getElementById(id);
          if (control) { control.disabled = true; control.hidden = true; }
        });
      } else if (!outcome.ok) { reenable(); }
      if (result) {
        if (!outcome.ok) {
          var allowed = b.allowed ? ' Allowed: ' + b.allowed.min + ' up to (not including) ' + b.allowed.max_exclusive +
            ' in steps of ' + b.allowed.increment + '.' : '';
          result.textContent = (b.what || 'The request was not carried out.') + allowed + ' ' + (b.did || '') + ' ' + (b.next || '');
        } else if (b.status === 'approved') {
          result.textContent = 'Approved; the entry was handed to the Executor.';
        } else if (b.status === 'approved_reduced') {
          result.textContent = 'Approved at ' + b.approved_quantity + '; the entry was handed to the Executor.';
        } else if (b.status === 'rejected') {
          result.textContent = 'Rejected; nothing was placed.';
        } else {
          result.textContent = 'Cancelled, nothing placed: the re-check failed (' + (b.failed_rules || []).map(function (f) {
            return f.rule + ' measured ' + f.measured + ', limit ' + f.limit + ': ' + f.explanation;
          }).join('; ') + '). ' + (b.next || '');
        }
      }
    }).catch(function () {
      if (result) { result.textContent = 'The request could not be sent. Nothing was changed.'; }
      reenable();
    });
  }

  function approve() { decide('approve', {}); }

  function approveReduced() {
    var reduced = document.getElementById('approval-reduced');
    if (reduced && reduced.value.trim() !== '') { decide('approve', { quantity: reduced.value.trim() }); }
  }

  function reject() {
    var note = document.getElementById('approval-note');
    var text = note ? note.value.trim() : '';
    decide('reject', text === '' ? {} : { note: text });
  }

  // The threshold control (feature 009). The confirmation text comes from the server and goes in
  // through textContent; Dismiss sends nothing.
  var thresholdEnabled = true;
  var pendingRaise = null;

  function thresholdShown(t) { return t.value === 'unlimited' ? t.value : t.value + ' ' + t.quote; }

  function lockThreshold() {
    var locked = !thresholdEnabled || document.getElementById('disconnected') &&
      !document.getElementById('disconnected').hidden;
    ['threshold-input', 'threshold-save'].forEach(function (id) {
      var node = document.getElementById(id);
      if (node) { node.disabled = !!locked; }
    });
  }

  function applyThreshold(state) {
    var t = state.threshold;
    if (!t) { return; }
    setField('threshold-value', thresholdShown(t));
    setField('threshold-source', t.changed_at ? t.source + ', ' + t.changed_at : t.source);
    setField('threshold-disabled', t.disabled_reason || '');
    thresholdEnabled = !!t.enabled;
    lockThreshold();
    var list = document.getElementById('threshold-history');
    if (!list) { return; }
    while (list.firstChild) { list.removeChild(list.firstChild); }
    if (!t.history.length) {
      var none = document.createElement('li'); none.textContent = 'No change yet.'; list.appendChild(none);
    }
    t.history.forEach(function (c) {
      var item = document.createElement('li');
      item.textContent = c.at + ': ' + c.previous + ' \u2192 ' + c.new + ' (session ' + c.session + ')';
      list.appendChild(item);
    });
  }

  // Shows the kill in force, and how far a flatten got, from the pushed view state.
  function applyKilled(state) {
    var node = document.getElementById('kill-state');
    if (!node) { return; }
    var k = state.killed;
    if (!k) { node.textContent = 'Not killed.'; return; }
    var text = 'Killed (' + k.choice + ') ' + k.at + ', from ' + k.origin + '. Flatten: ' + k.flatten + '.';
    if (k.residual) { text += ' Residual left: ' + k.residual + '.'; }
    if (k.unconfirmed) { text += ' The position is not confirmed sold yet.'; }
    node.textContent = text;
  }

  // The resume button works only on a kill whose flatten is confirmed (or that kept positions);
  // otherwise it says why it does not.
  function applyResumeKilled(state) {
    var button = document.getElementById('resume-button');
    var reason = document.getElementById('resume-reason');
    if (!button || !reason) { return; }
    var k = state.killed;
    var why = '';
    if (!k) { why = 'The Instance is not killed, so there is nothing to resume.'; }
    else if (k.unconfirmed) { why = 'Flatten still in progress: the position is not yet sold.'; }
    button.disabled = why !== '';
    reason.textContent = why;
  }

  function postThreshold(value, token) {
    var meta = document.querySelector('meta[name="actrader-session"]');
    var result = document.getElementById('threshold-result');
    if (!meta) { return; }
    var payload = { value: value };
    if (token) { payload.confirm_token = token; }
    fetch('/api/threshold', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Actrader-Session': meta.getAttribute('content') },
      body: JSON.stringify(payload)
    }).then(function (response) {
      return response.json().then(function (body) { return { status: response.status, body: body }; });
    }).then(function (outcome) {
      var b = outcome.body || {};
      var dialog = document.getElementById('threshold-confirm');
      if (outcome.status === 409 && b.error === 'confirmation_required') {
        pendingRaise = { value: value, token: b.confirm_token };
        document.getElementById('threshold-confirm-text').textContent = b.text;
        dialog.hidden = false;
        return;
      }
      if (dialog) { dialog.hidden = true; }
      pendingRaise = null;
      if (result) {
        result.textContent = outcome.status === 200
          ? (b.applied ? 'Threshold is now ' + b.threshold + '.' : 'The threshold already was ' + b.threshold + '.')
          : (b.what || 'The change was not made.') + ' ' + (b.did || '') + ' ' + (b.next || '');
      }
    }).catch(function () {
      if (result) { result.textContent = 'The change could not be sent. Nothing was changed.'; }
    });
  }

  function seen() {
    lastMessage = Date.now();
    lastMessageAt = new Date().toISOString().slice(11, 19) + ' UTC';
    if (!stopped) { setDisconnected(false); }
  }

  function parse(event) {
    try { return JSON.parse(event.data); } catch (e) { return null; }
  }

  function connect() {
    if (document.documentElement.getAttribute('data-mode') !== 'live' || !window.EventSource) { return; }
    source = new EventSource('/events');
    source.addEventListener('state', function (event) {
      var state = parse(event);
      seen();
      if (state) { apply(state); }
    });
    source.addEventListener('heartbeat', seen);
    source.addEventListener('alerts', function (event) {
      var data = parse(event);
      seen();
      if (!data || !data.counts) { return; }
      setField('alerts-action-required', data.counts.action_required);
      setField('alerts-warning', data.counts.warning);
      setField('count-action-required', data.counts.action_required);
      setField('count-warning', data.counts.warning);
      setField('count-info', data.counts.info);
    });
    // The health panel follows the `health` event; a lost connection leaves the last known
    // readings in place and marks them stale through `data-last-known` (feature 007).
    source.addEventListener('health', function (event) {
      var report = parse(event);
      seen();
      if (!report || !report.items) { return; }
      var section = document.getElementById('health');
      if (section) { section.setAttribute('data-computed-at', report.computed_at); }
      for (var i = 0; i < report.items.length; i++) {
        var item = report.items[i];
        var row = document.querySelector('[data-health-item="' + item.item + '"]');
        if (!row) { continue; }
        row.setAttribute('data-status', item.status);
        var symbol = row.querySelector('.health-symbol');
        if (symbol) { symbol.textContent = item.symbol; }
        var status = row.querySelector('[data-field="health-status"]');
        if (status) { status.textContent = item.status_text; }
        var figure = row.querySelector('[data-field="health-figure"]');
        if (figure) { figure.textContent = item.figure; }
        var time = row.querySelector('[data-field="health-time"]');
        if (time) { time.textContent = item.measured_at ? 'measured ' + item.measured_at : 'never measured'; }
        var old = row.querySelector('.health-guidance');
        if (old) { row.removeChild(old); }
        if (item.guidance) {
          var list = document.createElement('dl');
          list.className = 'health-guidance';
          var parts = [['What is happening', item.guidance.happening],
                       ['What the system is doing', item.guidance.system_doing],
                       ['What you should do', item.guidance.operator_should]];
          for (var j = 0; j < parts.length; j++) {
            var dt = document.createElement('dt');
            dt.textContent = parts[j][0];
            var dd = document.createElement('dd');
            dd.textContent = parts[j][1];
            list.appendChild(dt);
            list.appendChild(dd);
          }
          row.appendChild(list);
        }
      }
    });
    source.addEventListener('settings', function () {
      seen();
      invalidateConfirmations('The settings changed, so the confirmation was closed. Read the cost again before confirming.');
      refreshSettings();
    });
    source.addEventListener('activity', function (event) {
      seen();
      onActivity(event);
    });
    var toggle = document.getElementById('feed-toggle');
    if (toggle) { toggle.addEventListener('click', toggleFeed); }
    // The Instance stopped: the page is now read-only and says so; it does not reconnect.
    source.addEventListener('stopped', function (event) {
      seen();
      var data = parse(event) || {};
      setField('state', 'Stopped');
      source.close();
      stopped = true;
      setDisconnected(true, 'Instance stopped' + (data.reason ? ' (' + data.reason + ')' : '') +
        ' \u2014 stale since ' + lastMessageAt + '; figures shown are the last known and no longer monitored.');
    });
    window.setInterval(function () {
      if (!stopped && Date.now() - lastMessage > SILENCE_MS) { setDisconnected(true); }
    }, 1000);
  }

  anchorServerClock();
  tickCountdown();
  window.setInterval(tickCountdown, 1000);
  window.setInterval(tickApproval, 1000);
  var approveButton = document.getElementById('approve');
  if (approveButton) { approveButton.addEventListener('click', approve); }
  var reducedInput = document.getElementById('approval-reduced');
  if (reducedInput) { reducedInput.addEventListener('input', reducedLabel); }
  var reducedButton = document.getElementById('approve-reduced');
  if (reducedButton) { reducedButton.addEventListener('click', approveReduced); }
  var rejectButton = document.getElementById('reject');
  if (rejectButton) { rejectButton.addEventListener('click', reject); }
  var thresholdForm = document.getElementById('threshold-form');
  if (thresholdForm) {
    var submitThreshold = function () {
      var input = document.getElementById('threshold-input');
      if (input && !input.disabled && input.value.trim() !== '') { postThreshold(input.value.trim(), null); }
    };
    document.getElementById('threshold-save').addEventListener('click', submitThreshold);
    document.getElementById('threshold-input').addEventListener('keydown', function (event) {
      if (event.key === 'Enter') { event.preventDefault(); submitThreshold(); }
    });
    document.getElementById('threshold-confirm-yes').addEventListener('click', function () {
      if (pendingRaise) { postThreshold(pendingRaise.value, pendingRaise.token); }
    });
    document.getElementById('threshold-confirm-no').addEventListener('click', function () {
      pendingRaise = null;
      document.getElementById('threshold-confirm').hidden = true;
      var result = document.getElementById('threshold-result');
      if (result) { result.textContent = 'Nothing was changed.'; }
    });
  }
  // The kill switch (feature 010). The confirmation text comes from the server and goes in through
  // textContent; Dismiss sends nothing. A kill works on a stale or disconnected page: the page
  // says so in the dialog instead of blocking it.
  var pendingKill = null;

  function killChoice() {
    var picked = document.querySelector('input[name="kill-choice"]:checked');
    return picked ? picked.value : 'keep_positions';
  }

  function killResult(text) {
    var result = document.getElementById('kill-result');
    if (result) { result.textContent = text; }
  }

  function postControl(route, payload) {
    var meta = document.querySelector('meta[name="actrader-session"]');
    if (!meta) { return Promise.reject(new Error('no session')); }
    return fetch('/api/control/' + route, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Actrader-Session': meta.getAttribute('content') },
      body: JSON.stringify(payload)
    }).then(function (response) {
      return response.json().then(function (body) { return { status: response.status, body: body }; });
    });
  }

  function previewKill() {
    var choice = killChoice();
    killResult('');
    postControl('kill/preview', { choice: choice }).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        killResult((b.what || 'The kill could not be prepared.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
        return;
      }
      pendingKill = { choice: choice, token: b.confirm_token };
      document.getElementById('kill-confirm-text').textContent = b.text;
      document.getElementById('kill-confirm-stale').hidden = !b.stale_warning;
      document.getElementById('kill-confirm').hidden = false;
    }).catch(function () {
      killResult('The kill could not be sent. Nothing was changed.');
    });
  }

  function confirmKill() {
    if (!pendingKill) { return; }
    var sent = pendingKill;
    pendingKill = null;
    document.getElementById('kill-confirm').hidden = true;
    postControl('kill', { choice: sent.choice, confirm_token: sent.token }).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        killResult((b.what || 'The kill was not carried out.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
      } else if (b.outcome === 'done') {
        killResult('Killed. No entry will be placed and no cycle will run.');
      } else if (b.outcome === 'no_change') {
        killResult('The Instance was already killed; nothing changed.');
      } else {
        var r = b.reason || {};
        killResult((r.what || 'The kill was refused.') + ' ' + (r.did || '') + ' ' + (r.next || ''));
      }
    }).catch(function () {
      killResult('The kill could not be sent. Nothing was changed.');
    });
  }

  function dismissKill() {
    pendingKill = null;
    document.getElementById('kill-confirm').hidden = true;
    killResult('Nothing was changed.');
  }

  // The resume from Killed. The text comes from the server and goes in through textContent;
  // Dismiss sends nothing.
  var pendingResume = null;

  function resumeResult(text) {
    var result = document.getElementById('resume-result');
    if (result) { result.textContent = text; }
  }

  function previewResume() {
    resumeResult('');
    postControl('resume/preview', { kind: 'killed' }).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        resumeResult((b.what || 'The resume could not be prepared.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
        return;
      }
      pendingResume = { token: b.confirm_token };
      document.getElementById('resume-confirm-text').textContent = b.text;
      document.getElementById('resume-confirm-stale').hidden = !b.stale_warning;
      document.getElementById('resume-confirm').hidden = false;
    }).catch(function () {
      resumeResult('The resume could not be sent. Nothing was changed.');
    });
  }

  function confirmResume() {
    if (!pendingResume) { return; }
    var sent = pendingResume;
    pendingResume = null;
    document.getElementById('resume-confirm').hidden = true;
    postControl('resume', { kind: 'killed', confirm_token: sent.token }).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        resumeResult((b.what || 'The resume was not carried out.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
      } else if (b.outcome === 'done') {
        resumeResult('Resumed. Nothing was placed; cycles restart at the next candle close.');
      } else {
        var r = b.reason || {};
        resumeResult((r.what || 'The resume was refused.') + ' ' + (r.did || '') + ' ' + (r.next || ''));
      }
    }).catch(function () {
      resumeResult('The resume could not be sent. Nothing was changed.');
    });
  }

  function dismissResume() {
    pendingResume = null;
    document.getElementById('resume-confirm').hidden = true;
    resumeResult('Nothing was changed.');
  }

  // The resume after a drawdown halt. No peak option is preselected; the Operator picks one, the
  // server writes the confirmation text, and Dismiss sends nothing.
  var pendingDrawdown = null;

  function peakChoice() {
    var picked = document.querySelector('input[name="resume-peak"]:checked');
    return picked ? picked.value : null;
  }

  function drawdownResult(text) {
    var result = document.getElementById('resume-drawdown-result');
    if (result) { result.textContent = text; }
  }

  function previewDrawdown() {
    var peak = peakChoice();
    if (!peak) { drawdownResult('Choose what happens to the peak first.'); return; }
    drawdownResult('');
    postControl('resume/preview', { kind: 'drawdown', peak: peak }).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        drawdownResult((b.what || 'The resume could not be prepared.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
        return;
      }
      pendingDrawdown = { peak: peak, token: b.confirm_token };
      document.getElementById('resume-drawdown-text').textContent = b.text;
      document.getElementById('resume-drawdown-confirm').hidden = false;
    }).catch(function () {
      drawdownResult('The resume could not be sent. Nothing was changed.');
    });
  }

  function confirmDrawdown() {
    if (!pendingDrawdown) { return; }
    var sent = pendingDrawdown;
    pendingDrawdown = null;
    document.getElementById('resume-drawdown-confirm').hidden = true;
    postControl('resume', { kind: 'drawdown', peak: sent.peak, confirm_token: sent.token }).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        drawdownResult((b.what || 'The resume was not carried out.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
      } else if (b.outcome === 'done') {
        drawdownResult('Resumed after the drawdown halt.');
      } else {
        var r = b.reason || {};
        drawdownResult((r.what || 'The resume was refused.') + ' ' + (r.did || '') + ' ' + (r.next || ''));
      }
    }).catch(function () {
      drawdownResult('The resume could not be sent. Nothing was changed.');
    });
  }

  function dismissDrawdown() {
    pendingDrawdown = null;
    document.getElementById('resume-drawdown-confirm').hidden = true;
    drawdownResult('Nothing was changed.');
  }

  var drawdownButton = document.getElementById('resume-drawdown-button');
  if (drawdownButton) {
    drawdownButton.addEventListener('click', previewDrawdown);
    document.getElementById('resume-drawdown-yes').addEventListener('click', confirmDrawdown);
    document.getElementById('resume-drawdown-no').addEventListener('click', dismissDrawdown);
    Array.prototype.forEach.call(document.querySelectorAll('input[name="resume-peak"]'), function (r) {
      r.addEventListener('change', function () { drawdownButton.disabled = !peakChoice(); });
    });
  }

  // The resume after the 30-day AI spend halt: the server writes the text with the figures, the
  // Operator must tick the acknowledgement, and Dismiss sends nothing.
  var pendingAiSpend = null;

  function aiSpendResult(text) {
    var result = document.getElementById('resume-ai-spend-result');
    if (result) { result.textContent = text; }
  }

  function previewAiSpend() {
    aiSpendResult('');
    postControl('resume_ai_spend/preview', { acknowledged: true }).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        aiSpendResult((b.what || 'The resume could not be prepared.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
        return;
      }
      pendingAiSpend = { token: b.confirm_token };
      document.getElementById('resume-ai-spend-text').textContent = b.text;
      document.getElementById('resume-ai-spend-ack').checked = false;
      document.getElementById('resume-ai-spend-yes').disabled = true;
      document.getElementById('resume-ai-spend-confirm').hidden = false;
    }).catch(function () {
      aiSpendResult('The resume could not be sent. Nothing was changed.');
    });
  }

  function confirmAiSpend() {
    if (!pendingAiSpend || !document.getElementById('resume-ai-spend-ack').checked) { return; }
    var sent = pendingAiSpend;
    pendingAiSpend = null;
    document.getElementById('resume-ai-spend-confirm').hidden = true;
    postControl('resume_ai_spend', { acknowledged: true, confirm_token: sent.token }).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        aiSpendResult((b.what || 'The resume was not carried out.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
      } else if (b.outcome === 'done') {
        aiSpendResult('Resumed after the AI spend halt.');
      } else if (b.outcome === 'no_change') {
        aiSpendResult('The halt was already cleared. Nothing was changed.');
      } else {
        var r = b.reason || {};
        aiSpendResult((r.what || 'The resume was refused.') + ' ' + (r.did || '') + ' ' + (r.next || ''));
      }
    }).catch(function () {
      aiSpendResult('The resume could not be sent. Nothing was changed.');
    });
  }

  function dismissAiSpend() {
    pendingAiSpend = null;
    document.getElementById('resume-ai-spend-confirm').hidden = true;
    aiSpendResult('Nothing was changed.');
  }

  var aiSpendButton = document.getElementById('resume-ai-spend-button');
  if (aiSpendButton) {
    aiSpendButton.addEventListener('click', previewAiSpend);
    document.getElementById('resume-ai-spend-yes').addEventListener('click', confirmAiSpend);
    document.getElementById('resume-ai-spend-no').addEventListener('click', dismissAiSpend);
    document.getElementById('resume-ai-spend-ack').addEventListener('change', function (e) {
      document.getElementById('resume-ai-spend-yes').disabled = !e.target.checked;
    });
  }

  var resumeButton = document.getElementById('resume-button');
  if (resumeButton) {
    resumeButton.addEventListener('click', previewResume);
    document.getElementById('resume-confirm-yes').addEventListener('click', confirmResume);
    document.getElementById('resume-confirm-no').addEventListener('click', dismissResume);
  }
  var killButton = document.getElementById('kill-button');
  if (killButton) {
    killButton.addEventListener('click', previewKill);
    document.getElementById('kill-confirm-yes').addEventListener('click', confirmKill);
    document.getElementById('kill-confirm-no').addEventListener('click', dismissKill);
  }

  // The manual position controls (feature 010, user story 4): close at market, cancel the resting
  // entry, tighten the stop, request a cycle. Each is off when the desk would refuse it (the view
  // state says why), and all four are off while the page is stale or disconnected. The
  // confirmation text comes from the server and goes in through textContent.
  var manualState = null;
  var pendingManual = null;
  var MANUAL = {
    close: { key: 'close', route: 'close' },
    cancel: { key: 'cancel_entry', route: 'cancel-entry' },
    tighten: { key: 'tighten_stop', route: 'tighten-stop' },
    cycle: { key: 'request_cycle', route: 'request-cycle' }
  };

  function manualLocked(state) {
    var banner = document.getElementById('disconnected');
    return (banner && !banner.hidden) || (state && state.connection && state.connection.stale);
  }

  function applyManualControls(state) {
    manualState = state;
    var c = state.controls;
    if (!c) { return; }
    var locked = manualLocked(state);
    Object.keys(MANUAL).forEach(function (id) {
      var button = document.getElementById('manual-' + id);
      var reason = document.getElementById('manual-' + id + '-reason');
      if (!button) { return; }
      var control = c[MANUAL[id].key];
      var why = control.enabled ? '' : control.reason;
      if (control.enabled && locked) { why = 'The page is stale or disconnected.'; }
      button.disabled = why !== '';
      if (reason) { reason.textContent = why; }
    });
    var input = document.getElementById('manual-tighten-input');
    if (input) {
      input.disabled = !c.tighten_stop.enabled || !!locked;
      if (c.current_stop) { input.placeholder = c.current_stop; }
    }
  }

  function manualResult(text) {
    var result = document.getElementById('manual-result');
    if (result) { result.textContent = text; }
  }

  function manualParams(id) {
    if (id === 'cancel') {
      var order = manualState && manualState.controls && manualState.controls.entry_order_id;
      return order ? { order_id: order } : null;
    }
    if (id === 'tighten') {
      var input = document.getElementById('manual-tighten-input');
      var value = input ? input.value.trim() : '';
      return value === '' ? null : { new_stop: value };
    }
    return {};
  }

  function previewManual(id) {
    manualResult('');
    var params = manualParams(id);
    if (!params) {
      manualResult(id === 'tighten' ? 'Enter the new stop price first.' : 'There is no entry order to cancel.');
      return;
    }
    postControl(MANUAL[id].route + '/preview', params).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        manualResult((b.what || 'The control could not be prepared.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
        return;
      }
      pendingManual = { id: id, params: params, token: b.confirm_token };
      document.getElementById('manual-confirm-text').textContent = b.text;
      document.getElementById('manual-confirm').hidden = false;
    }).catch(function () {
      manualResult('The control could not be sent. Nothing was changed.');
    });
  }

  function confirmManual() {
    if (!pendingManual) { return; }
    var sent = pendingManual;
    pendingManual = null;
    document.getElementById('manual-confirm').hidden = true;
    var payload = { confirm_token: sent.token };
    Object.keys(sent.params).forEach(function (k) { payload[k] = sent.params[k]; });
    postControl(MANUAL[sent.id].route, payload).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        manualResult((b.what || 'The control was not carried out.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
      } else if (b.outcome === 'done') {
        manualResult('Done.');
      } else if (b.outcome === 'no_change') {
        manualResult('Nothing needed changing.');
      } else {
        var r = b.reason || {};
        manualResult((r.what || 'The control was refused.') + ' ' + (r.did || '') + ' ' + (r.next || ''));
      }
    }).catch(function () {
      manualResult('The control could not be sent. Nothing was changed.');
    });
  }

  function dismissManual() {
    pendingManual = null;
    document.getElementById('manual-confirm').hidden = true;
    manualResult('Nothing was changed.');
  }

  Object.keys(MANUAL).forEach(function (id) {
    var button = document.getElementById('manual-' + id);
    if (button) { button.addEventListener('click', function () { previewManual(id); }); }
  });
  var manualYes = document.getElementById('manual-confirm-yes');
  if (manualYes) {
    manualYes.addEventListener('click', confirmManual);
    document.getElementById('manual-confirm-no').addEventListener('click', dismissManual);
  }

  // The settings page (feature 011). Each row has its own form with a one-time request id; every
  // control is locked while the stream is stale or disconnected, and a submit on a locked control
  // sends nothing and queues nothing (FR-018). Server text goes in through textContent only.
  function uuid7() {
    var bytes = new Uint8Array(16);
    window.crypto.getRandomValues(bytes);
    var ms = Date.now();
    for (var i = 5; i >= 0; i--) { bytes[i] = ms % 256; ms = Math.floor(ms / 256); }
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    var hex = Array.prototype.map.call(bytes, function (b) { return ('0' + b.toString(16)).slice(-2); }).join('');
    return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join('-');
  }

  function settingsLocked() {
    var banner = document.getElementById('disconnected');
    return !!(banner && !banner.hidden) || stopped;
  }

  function lockSettings() {
    var locked = settingsLocked();
    if (locked) { invalidateConfirmations(null); }
    var controls = document.querySelectorAll('.setting-form input, .setting-form button');
    for (var i = 0; i < controls.length; i++) { controls[i].disabled = locked; }
    var results = document.querySelectorAll('.setting-form .result');
    if (locked) {
      for (var j = 0; j < results.length; j++) {
        results[j].textContent = 'Live updates stopped — the page cannot change settings until they resume.';
      }
    }
  }

  function settingsResult(form, text) {
    var node = form.querySelector('.result');
    if (node) { node.textContent = text; }
  }

  function settingsPost(rest, payload) {
    var meta = document.querySelector('meta[name="actrader-session"]');
    return window.fetch('/api/settings/' + rest, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Actrader-Session': meta.getAttribute('content') },
      body: JSON.stringify(payload)
    }).then(function (response) {
      return response.json().then(function (body) { return { status: response.status, body: body }; });
    });
  }

  function settingsRefusalText(b) {
    return b.message || b.accepted || ((b.what || 'The change was not made.') + ' ' + (b.did || '') + ' ' + (b.next || ''));
  }

  function closeConfirmation(form) {
    var box = form.querySelector('.confirmation');
    if (box && box.parentNode) { box.parentNode.removeChild(box); }
  }

  // An open confirmation is only true for the values it was worked out from: drop it when the
  // settings change or the page can no longer change them.
  function invalidateConfirmations(note) {
    var boxes = document.querySelectorAll('.setting-form .confirmation');
    for (var i = 0; i < boxes.length; i++) {
      var form = boxes[i].closest('.setting-form');
      closeConfirmation(form);
      if (form && note) { settingsResult(form, note); }
      if (form) { form.setAttribute('data-request-id', uuid7()); }
    }
  }

  function applySetting(form, key, payload) {
    if (settingsLocked()) { closeConfirmation(form); lockSettings(); return; }
    settingsPost(encodeURIComponent(key), payload).then(function (outcome) {
      var b = outcome.body || {};
      closeConfirmation(form);
      if (outcome.status === 200 && b.outcome === 'pending') {
        settingsResult(form, 'Recorded. It takes effect ' + b.takes_effect + '.');
      } else if (outcome.status === 200) {
        settingsResult(form, b.outcome === 'cancelled_pending' ? 'The pending change was cancelled.' : 'Nothing needed changing.');
      } else if (b.reason === 'stale') {
        settingsResult(form, 'The setting changed while you were reading (now ' + b.in_force_now + '). ' + settingsRefusalText(b));
      } else {
        settingsResult(form, settingsRefusalText(b));
      }
      form.setAttribute('data-request-id', uuid7());
    }).catch(function () {
      settingsResult(form, 'The change could not be sent. Nothing was changed.');
    });
  }

  function showConfirmation(form, key, payload, preview) {
    closeConfirmation(form);
    var confirmation = preview.confirmation;
    var box = document.createElement('div');
    box.className = 'confirmation';
    box.setAttribute('role', 'alertdialog');
    var text = document.createElement('p');
    text.className = 'confirmation-text';
    text.textContent = confirmation ? confirmation.text : 'Apply this change?';
    box.appendChild(text);
    if (confirmation && confirmation.figures_used && confirmation.figures_used.length) {
      var list = document.createElement('ul');
      confirmation.figures_used.forEach(function (pair) {
        var item = document.createElement('li');
        item.textContent = pair[0] + ': ' + pair[1];
        list.appendChild(item);
      });
      box.appendChild(list);
    }
    (preview.warnings || []).forEach(function (warning) {
      var note = document.createElement('p');
      note.className = 'warning';
      note.textContent = 'Warning: ' + warning;
      box.appendChild(note);
    });
    var yes = document.createElement('button');
    yes.type = 'button';
    yes.className = 'confirm-yes';
    yes.textContent = confirmation ? 'Confirm and loosen' : 'Apply';
    var no = document.createElement('button');
    no.type = 'button';
    no.className = 'confirm-no';
    no.textContent = 'Dismiss';
    yes.addEventListener('click', function () {
      payload.confirm_token = confirmation ? confirmation.token : null;
      applySetting(form, key, payload);
    });
    // Dismissing sends nothing: no token is spent and nothing is recorded or queued.
    no.addEventListener('click', function () {
      closeConfirmation(form);
      form.setAttribute('data-request-id', uuid7());
      settingsResult(form, 'Dismissed. Nothing was changed.');
    });
    box.appendChild(yes);
    box.appendChild(no);
    form.appendChild(box);
    settingsResult(form, '');
  }

  function submitSetting(form, event) {
    event.preventDefault();
    if (settingsLocked()) { lockSettings(); return; }
    var key = form.getAttribute('data-key');
    var payload = { request_id: form.getAttribute('data-request-id') || uuid7(), value: form.elements.value.value.trim(), confirm_token: null };
    settingsPost(encodeURIComponent(key) + '/preview', { request_id: payload.request_id, value: payload.value }).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) {
        settingsResult(form, settingsRefusalText(b));
        return;
      }
      if (b.confirmation || (b.warnings && b.warnings.length)) {
        showConfirmation(form, key, payload, b);
      } else {
        applySetting(form, key, payload);
      }
    }).catch(function () {
      settingsResult(form, 'The change could not be sent. Nothing was changed.');
    });
  }

  // Save as profile (feature 011, user story 6): preview first; an existing profile is replaced
  // only after its old and new values are read and confirmed.
  function submitProfile(form, event) {
    event.preventDefault();
    if (settingsLocked()) { lockSettings(); return; }
    var name = form.elements.name.value.trim();
    var requestId = form.getAttribute('data-request-id') || uuid7();
    settingsPost('profile/preview', { request_id: requestId, name: name }).then(function (outcome) {
      var b = outcome.body || {};
      if (outcome.status !== 200) { settingsResult(form, settingsRefusalText(b)); return; }
      var save = function () {
        settingsPost('profile', { request_id: requestId, name: name, confirm_token: b.token }).then(function (done) {
          var d = done.body || {};
          closeConfirmation(form);
          form.setAttribute('data-request-id', uuid7());
          if (done.status === 200) {
            settingsResult(form, (d.outcome === 'overwritten' ? 'Replaced profile ' : 'Saved profile ') + d.name + ' at ' + d.path + '. This Instance did not change.');
          } else {
            settingsResult(form, settingsRefusalText(d));
          }
        }).catch(function () { settingsResult(form, 'The profile could not be sent. Nothing was saved.'); });
      };
      if (!b.exists) { save(); return; }
      closeConfirmation(form);
      var box = document.createElement('div');
      box.className = 'confirmation';
      var text = document.createElement('p');
      text.textContent = b.text;
      var yes = document.createElement('button');
      yes.type = 'button';
      yes.textContent = 'Replace profile';
      var no = document.createElement('button');
      no.type = 'button';
      no.textContent = 'Dismiss';
      yes.addEventListener('click', save);
      no.addEventListener('click', function () {
        closeConfirmation(form);
        form.setAttribute('data-request-id', uuid7());
        settingsResult(form, 'Dismissed. Nothing was saved.');
      });
      box.appendChild(text);
      box.appendChild(yes);
      box.appendChild(no);
      form.appendChild(box);
      settingsResult(form, '');
    }).catch(function () { settingsResult(form, 'The profile could not be sent. Nothing was saved.'); });
  }

  (function () {
    var forms = document.querySelectorAll('.profile-form');
    for (var i = 0; i < forms.length; i++) {
      (function (form) { form.addEventListener('submit', function (event) { submitProfile(form, event); }); })(forms[i]);
    }
  })();

  function refreshSettings() {
    if (!document.querySelector('main.settings')) { return; }
    window.fetch('/api/settings').then(function (response) { return response.json(); }).then(function (data) {
      (data.settings || []).forEach(function (row) {
        var article = document.querySelector('.setting[data-key="' + row.key + '"]');
        if (!article) { return; }
        var value = article.querySelector('[data-field="value"]');
        if (value) { value.textContent = row.value; }
        var sourceNode = article.querySelector('[data-field="source"]');
        if (sourceNode) { sourceNode.textContent = 'Source: ' + row.source_label; }
        var badge = article.querySelector('[data-field="pending"]');
        if (row.pending && !badge) {
          badge = document.createElement('p');
          badge.setAttribute('data-field', 'pending');
          badge.className = 'badge';
          article.insertBefore(badge, article.querySelector('form'));
        }
        if (badge) {
          if (row.pending) { badge.textContent = 'Pending: ' + row.pending.value + ' — takes effect ' + (row.pending.takes_effect || 'at the next candle close'); }
          else if (badge.parentNode) { badge.parentNode.removeChild(badge); }
        }
      });
    }).catch(function () {});
  }

  var settingForms = document.querySelectorAll('.setting-form');
  for (var sf = 0; sf < settingForms.length; sf++) {
    (function (form) { form.addEventListener('submit', function (event) { submitSetting(form, event); }); })(settingForms[sf]);
  }
  // Alert centre (feature 013): acknowledge and dismiss are guarded POSTs; the page reloads after
  // a recorded action so the lists and counts come from the server.
  function alertAction(button) {
    var meta = document.querySelector('meta[name="actrader-session"]');
    var result = document.getElementById('alert-result');
    if (!meta) { return; }
    button.disabled = true;
    window.fetch('/api/alerts/' + encodeURIComponent(button.getAttribute('data-alert-id')) + '/' + button.getAttribute('data-action'), {
      method: 'POST',
      headers: { 'x-actrader-session': meta.getAttribute('content') }
    }).then(function (response) {
      return response.json().then(function (body) { return { ok: response.ok, body: body }; });
    }).then(function (r) {
      if (!r.ok) {
        if (result) { result.textContent = [r.body.what_happened, r.body.what_system_did, r.body.what_to_do].join(' '); }
        button.disabled = false;
        return;
      }
      if (result) { result.textContent = r.body.message || ('Alert ' + r.body.state + '.'); }
      window.location.reload();
    }).catch(function () {
      if (result) { result.textContent = 'The request could not be sent. Nothing was changed; reload the page and try again.'; }
      button.disabled = false;
    });
  }

  var alertButtons = document.querySelectorAll('button[data-alert-id][data-action]');
  for (var ab = 0; ab < alertButtons.length; ab++) {
    (function (button) { button.addEventListener('click', function () { alertAction(button); }); })(alertButtons[ab]);
  }

  // Notification settings (feature 013): the minimum severity is a guarded POST; the page reloads
  // after a recorded change so the shown value comes from the server.
  var notifySave = document.getElementById('notify-min-severity-save');
  var notifySelect = document.getElementById('notify-min-severity');
  if (notifySave && notifySelect) {
    notifySave.addEventListener('click', function () {
      var meta = document.querySelector('meta[name="actrader-session"]');
      var result = document.getElementById('notify-result');
      if (!meta) { return; }
      notifySave.disabled = true;
      window.fetch('/api/settings/' + 'notify.min_severity', {
        method: 'POST',
        headers: { 'x-actrader-session': meta.getAttribute('content'), 'content-type': 'application/json' },
        body: JSON.stringify({ value: notifySelect.value })
      }).then(function (response) {
        return response.json().then(function (body) { return { ok: response.ok, body: body }; });
      }).then(function (r) {
        if (!r.ok) {
          if (result) { result.textContent = [r.body.what_happened, r.body.what_system_did, r.body.what_to_do].join(' '); }
          notifySave.disabled = false;
          return;
        }
        window.location.reload();
      }).catch(function () {
        if (result) { result.textContent = 'The request could not be sent. Nothing was changed; reload the page and try again.'; }
        notifySave.disabled = false;
      });
    });
  }

  // The daily summary hour (feature 013, US5): the same guarded POST, value a number 0-23.
  var hourSave = document.getElementById('notify-summary-hour-save');
  var hourSelect = document.getElementById('notify-summary-hour');
  if (hourSave && hourSelect) {
    hourSave.addEventListener('click', function () {
      var meta = document.querySelector('meta[name="actrader-session"]');
      var result = document.getElementById('notify-result');
      if (!meta) { return; }
      hourSave.disabled = true;
      window.fetch('/api/settings/' + 'notify.summary_hour', {
        method: 'POST',
        headers: { 'x-actrader-session': meta.getAttribute('content'), 'content-type': 'application/json' },
        body: JSON.stringify({ value: parseInt(hourSelect.value, 10) })
      }).then(function (response) {
        return response.json().then(function (body) { return { ok: response.ok, body: body }; });
      }).then(function (r) {
        if (!r.ok) {
          if (result) { result.textContent = [r.body.what_happened, r.body.what_system_did, r.body.what_to_do].join(' '); }
          hourSave.disabled = false;
          return;
        }
        window.location.reload();
      }).catch(function () {
        if (result) { result.textContent = 'The request could not be sent. Nothing was changed; reload the page and try again.'; }
        hourSave.disabled = false;
      });
    });
  }

  // "Send test notification" (feature 013, US3): one guarded POST that waits for the result (at
  // most 15 s) and shows it beside the channel setting. No alert is created.
  var testSend = document.getElementById('notify-test-send');
  if (testSend) {
    testSend.addEventListener('click', function () {
      var meta = document.querySelector('meta[name="actrader-session"]');
      var result = document.getElementById('notify-test-result');
      if (!meta) { return; }
      testSend.disabled = true;
      if (result) { result.textContent = 'Sending the test notification…'; }
      window.fetch('/api/notifications/test', {
        method: 'POST',
        headers: { 'x-actrader-session': meta.getAttribute('content') }
      }).then(function (response) {
        return response.json().then(function (body) { return { ok: response.ok, body: body }; });
      }).then(function (r) {
        testSend.disabled = false;
        if (!r.ok) {
          if (result) { result.textContent = [r.body.what_happened, r.body.what_system_did, r.body.what_to_do].join(' '); }
          return;
        }
        if (result) {
          result.textContent = r.body.result === 'delivered'
            ? 'Delivered: the destination accepted the test message.'
            : (r.body.result === 'still_trying' ? 'Still trying: ' : 'Failed: ') + [r.body.reason + '.', r.body.system_did, r.body.what_to_do].join(' ');
        }
      }).catch(function () {
        testSend.disabled = false;
        if (result) { result.textContent = 'The request could not be sent. Nothing was sent; reload the page and try again.'; }
      });
    });
  }

  // Recovery panel (feature 014): dismissing a finished summary is a guarded form POST; the page
  // reloads after a recorded dismissal so the panel disappears.
  var recoveryDismiss = document.querySelector('button[data-recovery-dismiss]');
  if (recoveryDismiss) {
    recoveryDismiss.addEventListener('click', function () {
      var meta = document.querySelector('meta[name="actrader-session"]');
      var section = document.getElementById('recovery');
      var result = document.getElementById('recovery-result');
      if (!meta || !section) { return; }
      recoveryDismiss.disabled = true;
      window.fetch('/instances/' + encodeURIComponent(section.getAttribute('data-instance')) + '/recovery/dismiss', {
        method: 'POST',
        headers: { 'x-actrader-session': meta.getAttribute('content'), 'content-type': 'application/x-www-form-urlencoded' },
        body: 'summary_id=' + encodeURIComponent(section.getAttribute('data-summary-id'))
      }).then(function (response) {
        if (response.ok) { window.location.reload(); return; }
        return response.json().then(function (body) {
          if (result) { result.textContent = [body.what, body.did, body.next].join(' '); }
          recoveryDismiss.disabled = false;
        });
      }).catch(function () {
        if (result) { result.textContent = 'The request could not be sent. Nothing was changed; reload the page and try again.'; }
        recoveryDismiss.disabled = false;
      });
    });
  }

  // Recovery panel (feature 014): re-running reconciliation is the same guarded POST; the page
  // reloads once the desk has answered so the panel shows the result.
  var recoveryReconcile = document.querySelector('button[data-recovery-reconcile]');
  if (recoveryReconcile) {
    recoveryReconcile.addEventListener('click', function () {
      var meta = document.querySelector('meta[name="actrader-session"]');
      var section = document.getElementById('recovery');
      var result = document.getElementById('recovery-result');
      if (!meta || !section) { return; }
      recoveryReconcile.disabled = true;
      window.fetch('/instances/' + encodeURIComponent(section.getAttribute('data-instance')) + '/reconcile', {
        method: 'POST',
        headers: { 'x-actrader-session': meta.getAttribute('content'), 'content-type': 'application/x-www-form-urlencoded' },
        body: ''
      }).then(function (response) {
        if (response.ok) { window.location.reload(); return; }
        return response.json().then(function (body) {
          if (result) { result.textContent = [body.what, body.did, body.next].join(' '); }
          recoveryReconcile.disabled = false;
        });
      }).catch(function () {
        if (result) { result.textContent = 'The request could not be sent. Nothing was changed; reload the page and try again.'; }
        recoveryReconcile.disabled = false;
      });
    });
  }

  connect();
})();

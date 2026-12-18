// BMZ対戦 UI。/ui のWebSocket（またはデモ）から届く state を描画する。
// overlay.js もこのモジュールの部品（board / graph / connect）を使う。
import { Playfield } from '/assets/playfield.js';

/* ============================================================
 * 共通の小道具
 * ============================================================ */

/** 要素を作る。文字列はすべてテキストノードになる（innerHTMLは使わない）。 */
export function h(tag, props, ...kids) {
  const el = document.createElement(tag);
  if (props) {
    for (const [k, v] of Object.entries(props)) {
      if (v === false || v === null || v === undefined) continue;
      if (k === 'class') el.className = v;
      else if (k === 'text') el.textContent = v;
      else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
      else if (v === true) el.setAttribute(k, '');
      else el.setAttribute(k, v);
    }
  }
  for (const c of kids.flat()) if (c !== null && c !== undefined && c !== false) el.append(c);
  return el;
}

export function setText(el, t) {
  t = String(t);
  if (el.textContent !== t) el.textContent = t;
}

export const MINUS = '−';

export function fmtDiff(n) {
  n = Math.round(n);
  if (n > 0) return '+' + n;
  if (n < 0) return MINUS + (-n);
  return '±0';
}

export function fmtRate(ex, max) {
  return (max > 0 ? (ex / max) * 100 : 0).toFixed(2) + '%';
}

const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');

/* ============================================================
 * アリーナ（3人以上）の表示の決まり（docs/battle-arena.md 2.2, 14）
 * 順位・比べる相手・差・同じ位置のEXは、すべて state の値をそのまま使う。
 * ここで決めるのは、並びと色（自分が先頭、ほかは席の番号順）と、文字の形だけ。
 * ============================================================ */

/** 席の一覧から、並びと色を決める。自分がいれば自分が先頭で青、いなければ（見学）2番目の色から。 */
export function arenaLayout(seats, me) {
  const sorted = [...seats].sort((a, b) => a - b);
  const self = sorted.includes(me);
  const order = self ? [me, ...sorted.filter((s) => s !== me)] : sorted;
  const offset = self ? 0 : 1;
  return new Map(order.map((seat, pos) => [seat, { pos, color: `var(--arena-${Math.min(pos + offset, 7) + 1})` }]));
}

const ORDINAL = ['th', 'st', 'nd', 'rd'];
/** 1st / 2nd / 3rd / 4th … */
export function ordinal(n) {
  const m = n % 100;
  return n + (m >= 11 && m <= 13 ? 'th' : ORDINAL[n % 10 > 3 ? 0 : n % 10]);
}

/** 差。0001〜9999 のように4桁にそろえる。負の符号は − （U+2212）。 */
export function fmtDiffPad(n) {
  n = Math.round(n);
  return (n < 0 ? MINUS : '+') + String(Math.abs(n)).padStart(4, '0');
}

export const pad4 = (n) => String(Math.max(0, Math.round(n))).padStart(4, '0');

/** クリアの名前（state の clear）→ 枠つきの短い文字と色。 */
const CLEAR_LAMP = {
  no_play: ['NO PLAY', 'var(--dim)'],
  failed: ['FAILED', 'var(--bad)'],
  assist_easy: ['ASSIST EASY', 'var(--dim)'],
  light_assist_easy: ['L-ASSIST EASY', 'var(--dim)'],
  easy: ['EASY', '#7BD389'],
  normal: ['CLEAR', '#6FB3FF'],
  hard: ['HARD', 'var(--key-white)'],
  ex_hard: ['EX HARD', 'var(--great)'],
  full_combo: ['FULL COMBO', '#3DE0E0'],
  perfect: ['PERFECT', '#3DE0E0'],
  max: ['MAX', 'var(--great)'],
};
export function clearLamp(name) {
  return CLEAR_LAMP[name] || [String(name || '').toUpperCase().replace(/_/g, ' '), 'var(--dim)'];
}

/* ============================================================
 * 名前と勝ち数
 * ============================================================ */

/** 相手のプレイヤーの表示名。bmz-player は BMZ、openlr2 は OpenLR2-Battle、ほかはそのまま。 */
export function appLabel(app) {
  if (typeof app !== 'string' || !app) return '';
  if (app === 'bmz-player') return 'BMZ';
  if (app === 'openlr2') return 'OpenLR2-Battle';
  return app;
}

/** 使った配置オプションの表記（docs/battle.md 20.6）。値がなければ空。反転がかかっていれば後ろに「（反転）」。 */
const ARRANGE_NAMES = {
  off: '正規', mirror: 'MIRROR', random: 'RANDOM', 'r-random': 'R-RANDOM',
  'h-random': 'H-RANDOM', 's-random': 'S-RANDOM', 'all-scratch': 'ALL-SCR',
};
export function arrangeLabel(arrange, mirror) {
  if (typeof arrange !== 'string') return '';
  const key = arrange.trim().toLowerCase();
  if (!key) return '';
  const name = ARRANGE_NAMES[key] || key.toUpperCase();
  return mirror ? `${name}（反転）` : name;
}

export function createBoard(root, { roles = true } = {}) {
  root.classList.add('board');
  const meName = h('strong', { class: 'b-name' });
  const peerName = h('strong', { class: 'b-name' });
  const peerApp = h('span', { class: 'b-role' });
  // 使った配置オプション（名前の下。OBSの重ねる表示には出さない）
  const meArr = h('span', { class: 'b-role b-arr' });
  const peerArr = h('span', { class: 'b-role b-arr' });
  const meWins = h('span', { class: 'b-wins me' });
  const peerWins = h('span', { class: 'b-wins peer' });
  const draws = h('div', { class: 'b-mid' });
  root.append(
    h('div', { class: 'b-side me' },
      h('div', { class: 'b-who' }, meName, roles ? h('span', { class: 'b-role', text: 'あなた' }) : null, roles ? meArr : null),
      meWins, h('span', { class: 'vh', text: '勝' })),
    draws,
    h('div', { class: 'b-side peer' },
      peerWins, h('span', { class: 'vh', text: '勝' }),
      h('div', { class: 'b-who' }, peerName, peerApp, roles ? h('span', { class: 'b-role', text: '相手' }) : null, roles ? peerArr : null)));
  return {
    update(room) {
      if (!room) { root.hidden = true; return; }
      root.hidden = false;
      setText(meName, room.me?.name || 'あなた');
      meName.title = room.me?.name || '';
      setText(peerName, room.peer?.name || '相手');
      peerName.title = room.peer?.name || '';
      const app = appLabel(room.peer?.app);
      setText(peerApp, app);
      peerApp.hidden = !app;
      const ra = arrangeLabel(room.round?.me?.arrange, room.round?.me?.mirror);
      const rp = arrangeLabel(room.round?.peer?.arrange, room.round?.peer?.mirror);
      setText(meArr, ra);
      meArr.hidden = !ra;
      setText(peerArr, rp);
      peerArr.hidden = !rp;
      setText(meWins, room.wins?.me ?? 0);
      setText(peerWins, room.wins?.peer ?? 0);
      const d = room.wins?.draws ?? 0;
      setText(draws, d > 0 ? `引き分け ${d}` : '');
    },
  };
}

/* ============================================================
 * スコアグラフ（この画面の主役）
 * ============================================================ */

const RANKS = [['AAA', 8 / 9], ['AA', 7 / 9], ['A', 6 / 9]];

export function createGraph(root) {
  root.classList.add('graph');
  const mkSlot = (side) => {
    const bar = h('div', { class: 'g-bar' });
    const fill = h('i');
    const ruler = h('div', { class: 'g-ruler' }, fill);
    return { el: h('div', { class: 'g-slot ' + side }, ruler, bar), bar, fill };
  };
  const me = mkSlot('me');
  const peer = mkSlot('peer');
  const diffEl = h('div', { class: 'g-diff zero', text: '±0' });
  const lines = h('div', { class: 'g-lines', 'aria-hidden': 'true' },
    RANKS.map(([name, f]) => h('div', { class: 'g-line', style: `bottom:${(f * 100).toFixed(3)}%` }, h('span', { text: name }))));
  const plot = h('div', { class: 'g-plot' }, lines, me.el, h('div', { class: 'g-mid' }, diffEl), peer.el);

  const mkStat = (side) => {
    const ex = h('span', { class: 'g-ex-n' });
    const rate = h('div', { class: 'g-rate' });
    const combo = h('span');
    const bp = h('span');
    return {
      el: h('div', { class: 'g-stat ' + side },
        h('div', { class: 'g-ex' }, ex, h('small', { text: 'EX' })),
        rate, h('div', { class: 'g-sub' }, combo, bp)),
      ex, rate, combo, bp,
    };
  };
  const sMe = mkStat('me');
  const sPeer = mkStat('peer');
  root.append(plot, h('div', { class: 'g-stats' }, sMe.el, h('div'), sPeer.el));

  const cur = { me: 0, peer: 0, diff: 0 };
  const tgt = { me: 0, peer: 0, diff: 0 };
  let countdown = null;
  let raf = 0;
  let last = 0;

  function apply() {
    me.bar.style.height = (cur.me * 100).toFixed(2) + '%';
    peer.bar.style.height = (cur.peer * 100).toFixed(2) + '%';
    if (countdown === null) setText(diffEl, fmtDiff(cur.diff));
  }
  function frame(now) {
    const dt = Math.min(100, now - last);
    last = now;
    const k = 1 - Math.exp(-dt / 110);
    let settled = true;
    for (const key of ['me', 'peer', 'diff']) {
      const d = tgt[key] - cur[key];
      const eps = key === 'diff' ? 0.05 : 0.0004;
      if (Math.abs(d) < eps) cur[key] = tgt[key];
      else { cur[key] += d * k; settled = false; }
    }
    apply();
    raf = settled ? 0 : requestAnimationFrame(frame);
  }
  function kick() {
    if (reduceMotion.matches) {
      cur.me = tgt.me; cur.peer = tgt.peer; cur.diff = tgt.diff;
      apply();
    } else if (!raf) {
      last = performance.now();
      raf = requestAnimationFrame(frame);
    }
  }
  function frac(p) { return p && p.max_ex > 0 ? Math.min(1, p.ex / p.max_ex) : 0; }
  function prog(p) { return p && p.total_notes > 0 ? Math.min(1, p.past_notes / p.total_notes) : 0; }
  function stat(s, p) {
    setText(s.ex, p?.ex ?? 0);
    setText(s.rate, fmtRate(p?.ex ?? 0, p?.max_ex ?? 0));
    setText(s.combo, `コンボ ${p?.combo ?? 0}`);
    setText(s.bp, `BP ${p?.bp ?? 0}`);
  }

  return {
    /** round: UiState.room.round。countdown: 3,2,1 のとき数字、それ以外はnull */
    update(round, cd = null) {
      const m = round?.me, p = round?.peer;
      tgt.me = frac(m); tgt.peer = frac(p);
      tgt.diff = round?.diff_at_same_note ?? 0;
      me.fill.style.height = (prog(m) * 100).toFixed(2) + '%';
      peer.fill.style.height = (prog(p) * 100).toFixed(2) + '%';
      stat(sMe, m); stat(sPeer, p);
      const sign = tgt.diff > 0 ? 'pos' : tgt.diff < 0 ? 'neg' : 'zero';
      if (cd !== null) {
        if (countdown !== cd) {
          countdown = cd;
          diffEl.className = 'g-diff count';
          diffEl.textContent = String(cd);
          if (!reduceMotion.matches) {
            diffEl.classList.remove('flip');
            void diffEl.offsetWidth;
            diffEl.classList.add('flip');
          }
        }
      } else {
        if (countdown !== null) { countdown = null; diffEl.classList.remove('flip'); }
        diffEl.className = 'g-diff ' + sign;
      }
      kick();
    },
  };
}

/* ============================================================
 * 接続
 * ============================================================ */

export function connect({ onState, onStream, onStatus }) {
  const demo = new URLSearchParams(location.search).get('demo');
  if (demo) return runDemo(demo, { onState, onStream, onStatus });

  const url = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ui`;
  let ws = null;
  let tries = 0;
  const schedule = () => {
    const wait = Math.min(5000, 400 * 2 ** Math.min(tries, 5));
    tries++;
    setTimeout(open, wait);
  };
  function open() {
    try { ws = new WebSocket(url); } catch { onStatus(false); schedule(); return; }
    ws.onopen = () => { tries = 0; onStatus(true); };
    ws.onmessage = (ev) => {
      let m;
      try { m = JSON.parse(ev.data); } catch { return; }
      if (!m || typeof m.type !== 'string') return;
      if (m.type === 'state') onState(m.state && typeof m.state === 'object' ? m.state : m);
      else onStream(m);
    };
    ws.onclose = () => { onStatus(false); schedule(); };
    ws.onerror = () => { try { ws.close(); } catch { /* 閉じ済み */ } };
  }
  open();
  return {
    send(obj) { if (ws && ws.readyState === 1) ws.send(JSON.stringify(obj)); },
  };
}

/* ============================================================
 * 文言
 * ============================================================ */

const MSG = {
  linkOff: 'BMZとつながっていません。BMZ メニュー → 連携・録画 で「対戦ツール連携」をオンにしてください。',
  linkOn: 'BMZ: つながっています',
  preparing: '接続を準備しています。',
  prewarmReady: 'すぐに部屋を作れます',
  bmzNameSuffix: '（BMZの名前）',
  prewarmFailed: '接続を用意できませんでした。部屋を作るときにもう一度試します。',
  joining: '部屋に入っています。',
  stage: {
    relay: '中継を起動しています',
    tunnel: '外からつながるアドレスを取得しています',
    settle: 'アドレスが使えるようになるのを待っています',
    probe: 'つながることを確認しています',
    connect: '中継サーバーにつないでいます',
  },
  codeEmpty: '招待コードを入れてください。',
  waitInvite: '相手が入るのを待っています。招待コードを相手に送ってください。',
  waitCode: '相手が入るのを待っています。部屋コードを相手に伝えてください。',
  publicChecking: 'サーバーを確認しています',
  publicTooOld: 'この版では公開サーバーを使えません。新しい版に更新してください。',
  updateAvail: '新しい版があります。',
  roomNotFoundCode: 'その部屋は見つかりません。部屋コードが正しいか、相手がまだ部屋にいるか確認してください。',
  report: {
    open: '問題を報告する',
    comment: '起きたこと（書かなくても送れます）',
    contact: '連絡先（返事がほしい場合だけ）',
    preview: '送る内容を見る',
    previewLoading: '読み込んでいます。',
    send: '送る',
    cancel: 'やめる',
    sending: '送っています。',
    failed: '送れませんでした。',
    save: 'ファイルに保存する',
    saved: '保存しました。',
    saveFailed: '保存できませんでした。',
  },
  lanNote: 'この招待コードは、同じネットワーク内の相手にだけ届きます。離れた相手と対戦するには、cloudflared を入れるか、詳しい設定で公開アドレスを指定してください。',
  copy: 'コピー',
  copied: 'コピーしました',
  copiedForPeer: 'コピーしました。相手に送ってください。',
  readyHint: '相手が曲を決めました。よければ「準備OK」を押してください。',
  copySelected: '選択しました',
  copySelectedHint: '選択した文字を Ctrl+C でコピーしてください。',
  relayConnecting: '中継サーバーにつないでいます。',
  relayErr: {
    unreachable: '中継サーバーにつながりません。URLを確認してください。',
    protocol_mismatch: '相手とバージョンが合っていません。どちらも最新のBMZ対戦にしてください。',
    room_not_found: 'その部屋は見つかりません。コードを確認してください。',
    room_full: 'その部屋はすでに2人います。',
    bad_request: '名前とコードを確認してください。',
    not_in_room: '部屋に入っていません。',
    tunnel_failed: '外からつながるアドレスを用意できませんでした。cloudflared が起動できるか確認してください。',
    relay_bind_failed: '中継を起動できませんでした。ポート39080をほかのプログラムが使っていないか確認してください。',
    bad_invite: '招待コードの形が正しくありません。相手から届いた文字列をそのまま貼ってください。',
    tunnel_rate_limited: 'Cloudflareが、新しい接続を一時的に受け付けていません。短い間に何度も接続を作ると起きます。10分ほど待ってから、もう一度「部屋を作る」を押してください。',
    rate_limited: 'サーバーが、短い間の接続を制限しています。数分待ってから、もう一度試してください。',
    server_full: 'サーバーが混み合っています。しばらく待ってから、もう一度試してください。',
    room_expired: '部屋の時間が切れました。もう一度部屋を作ってください。',
    client_too_old: 'この版では公開サーバーを使えません。新しい版に更新してください。',
    arena_unsupported: 'この中継サーバーでは、3人以上の部屋は作れません。',
  },
  startErr: {
    not_in_select: 'BMZを選曲画面にしてください。',
    chart_not_found: 'この譜面がBMZのライブラリにありません。',
    busy: 'BMZが別の処理中です。',
    failed: 'BMZで譜面を開始できませんでした。',
  },
  meMissing: 'この譜面がBMZのライブラリにありません。',
  peerMissing: '相手はこの譜面を持っていません。',
  mixedArrange: '相手とプレイヤーの種類が違うため、配置は各自で設定します。',
  sRandomNotAligned: 'S-RANDOM は、プレイヤーの種類が違う部屋ではまだ揃いません。',
  battleSRandom: 'この部屋の S-RANDOM は、対戦用の置き方です。縦連を避ける補正は入りません。',
  sameLayoutFlipped: '同じ配置（皿から見て同じ。2P側は左右反転）',
};

/**
 * 部屋の配置が S-RANDOM のときの説明（docs/battle.md 20.6.1, 23.4）。出さないときは空文字。
 * LR2 の種の部屋で、全員が対戦用の S-RANDOM に対応していれば（lr2_srandom_room）その旨、
 * そうでなければ「まだ揃いません」と出す。
 */
function sRandomRoomNote(room, arrange) {
  if (!room || !room.lr2_seed_room || arrange !== 's-random') return '';
  return room.lr2_srandom_room ? MSG.battleSRandom : MSG.sRandomNotAligned;
}

/** 配置オプションが対戦で使えず、準備OKを出せないときの説明（room.ready_blocked に実際の名前が入る）。 */
function blockedMsg(name) {
  return `この配置オプション（${String(name).toUpperCase()}）は対戦では使えません。プレイヤーで、正規・MIRROR・RANDOM・S-RANDOM のどれかにしてください。`;
}

/** ルールの違い（round.rule_notes）を、符号ごとに1行の文にする。 */
function ruleLines(round) {
  const notes = Array.isArray(round?.rule_notes) ? round.rule_notes : [];
  const lines = [];
  for (const code of notes) {
    if (code === 'total_notes') {
      lines.push(`ノーツ数が違います（あなた ${round.me?.total_notes ?? 0} / 相手 ${round.peer?.total_notes ?? 0}）。LNの数え方などの設定が違う可能性があります。`);
    } else if (code === 'rule_mode') {
      lines.push(`判定ルールが違います（あなた ${round.rule_modes?.me ?? ''} / 相手 ${round.rule_modes?.peer ?? ''}）。`);
    }
  }
  return lines;
}

// 部屋コードだけで入ろうとしたか（room_not_found の文言が変わる）
let joinWasBare = false;

function relayErrorText(code) {
  if (!code) return '';
  if (code === 'room_not_found' && joinWasBare) return MSG.roomNotFoundCode;
  return MSG.relayErr[code] || `中継サーバーでエラーが起きました（${code}）。`;
}

/* ============================================================
 * 問題を報告する（入口と部屋の画面の下）
 * ============================================================ */

function createReport(root, send, idp) {
  const comment = h('textarea', { id: `${idp}-comment`, rows: '3', maxlength: '2000', spellcheck: 'false' });
  const contact = h('input', { id: `${idp}-contact`, type: 'text', maxlength: '200', autocomplete: 'off', spellcheck: 'false' });
  const json = h('pre', { class: 'report-json', tabindex: '0', 'aria-label': MSG.report.preview });
  const preview = h('details', { class: 'report-preview' }, h('summary', { text: MSG.report.preview }), json);
  const bSend = h('button', { class: 'btn primary', type: 'button', text: MSG.report.send });
  const bCancel = h('button', { class: 'btn', type: 'button', text: MSG.report.cancel });
  const result = h('div', { class: 'report-result', role: 'status' });
  const body = h('div', { class: 'report-body' },
    h('div', { class: 'field' }, h('label', { for: `${idp}-comment`, text: MSG.report.comment }), comment),
    h('div', { class: 'field' }, h('label', { for: `${idp}-contact`, text: MSG.report.contact }), contact),
    preview,
    h('div', { class: 'report-actions' }, bSend, bCancel),
    result);
  const det = h('details', { class: 'report' }, h('summary', { text: MSG.report.open }), body);
  root.append(det);

  let submitted = false;
  let sig = '';
  const fields = () => ({ comment: comment.value, contact: contact.value });
  preview.addEventListener('toggle', () => {
    if (!preview.open) return;
    setText(json, MSG.report.previewLoading);
    send({ type: 'preview_report' });
  });
  det.addEventListener('toggle', () => {
    if (!det.open) { submitted = false; preview.open = false; sig = ''; result.replaceChildren(); }
  });
  bSend.addEventListener('click', () => { submitted = true; send({ type: 'send_report', ...fields() }); });
  bCancel.addEventListener('click', () => { det.open = false; det.querySelector('summary').focus(); });

  async function copyText(btn, text) {
    let ok = false;
    try { if (navigator.clipboard?.writeText) { await navigator.clipboard.writeText(text); ok = true; } } catch { /* 下の手段へ */ }
    setText(btn, ok ? MSG.copied : MSG.copySelected);
    setTimeout(() => setText(btn, MSG.copy), 1500);
  }

  return {
    update(s) {
      const r = s.reports || {};
      root.hidden = !r.available;
      const m = submitted ? r.manual : null;
      const key = JSON.stringify(m);
      bSend.disabled = m?.state === 'sending';
      if (key === sig) return;
      sig = key;
      if (!m) { result.replaceChildren(); return; }
      if (m.state === 'sending') {
        result.replaceChildren(h('p', { text: MSG.report.sending }));
      } else if (m.state === 'sent') {
        const copy = h('button', { class: 'btn small', type: 'button', text: MSG.copy });
        copy.addEventListener('click', () => copyText(copy, m.id || ''));
        result.replaceChildren(h('p', { text: `送りました。報告番号は ${m.id || ''} です。` }), copy);
      } else {
        const save = h('button', { class: 'btn small', type: 'button', text: MSG.report.save, disabled: !!m.file });
        save.addEventListener('click', () => send({ type: 'save_report_file', ...fields() }));
        result.replaceChildren(
          h('p', { text: MSG.report.failed }), save,
          m.file ? h('p', { class: 'sub', text: `${MSG.report.saved}${m.file}` }) : null,
          m.file_error ? h('p', { class: 'sub', text: MSG.report.saveFailed }) : null);
      }
    },
    setPreview(text) { setText(json, text); },
  };
}

/** 準備中の段階の一覧。root の中を更新する（作り直さないので、読み上げは段階が変わったときだけ）。 */
function createSteps(root) {
  const ol = h('ol', { class: 'steps', 'aria-live': 'polite' });
  root.append(ol);
  let sig = '';
  let rows = [];
  return {
    update(p) {
      const steps = Array.isArray(p.steps) ? p.steps.map(String) : [];
      const key = steps.join('|');
      if (key !== sig) {
        sig = key;
        rows = steps.map((id) => {
          const row = {
            li: h('li', null),
            label: h('span', { text: MSG.stage[id] || id }),
            state: h('span', { class: 'vh' }),
            count: h('span', { class: 'step-note step-count', 'aria-hidden': 'true' }),
            attempt: h('span', { class: 'step-note' }),
          };
          row.li.append(h('span', { class: 'step-mark', 'aria-hidden': 'true' }),
            h('span', { class: 'step-text' }, row.label, row.state, row.count, row.attempt));
          return row;
        });
        ol.replaceChildren(...rows.map((r) => r.li));
      }
      const cur = steps.indexOf(String(p.current));
      const a = p.attempt && Number.isFinite(p.attempt.n) && Number.isFinite(p.attempt.max) ? p.attempt : null;
      rows.forEach((r, i) => {
        const st = i < cur ? 'done' : i === cur ? 'current' : 'pending';
        if (r.li.className !== st) r.li.className = st;
        setText(r.state, st === 'done' ? '（完了）' : st === 'current' ? '（実行中）' : '');
        r.count.hidden = !(st === 'current' && typeof p.remaining_ms === 'number');
        setText(r.attempt, st === 'current' && a ? `（${a.n}回目 / ${a.max}回まで）` : '');
        if (st === 'current') r.li.setAttribute('aria-current', 'step'); else r.li.removeAttribute('aria-current');
      });
      root.hidden = false;
      tickCountdown();
    },
    hide() { root.hidden = true; },
  };
}

// 「あと約N秒」。状態が届いた時刻からの経過を引き、1秒未満にはしない。
const prog = { remaining: null, at: 0 };
const warm = { remaining: null, at: 0 };   // 起動時の先行準備（入口の1行）
const secLeft = (p) => Math.max(1, Math.ceil((p.remaining - (performance.now() - p.at)) / 1000));
const warmText = () => typeof warm.remaining === 'number'
  ? `接続を用意しています（あと約${secLeft(warm)}秒）` : '接続を用意しています';
// Cloudflareの新規接続制限（429）。残り時間は状態が届いた時刻から数え下げる。
const retry = { ms: null, at: 0 };
const retryLeft = () => (retry.ms > 0 ? retry.ms - (performance.now() - retry.at) : 0);
const retryMinutes = () => Math.max(1, Math.ceil(retryLeft() / 60000));
function retryLine() {
  if (!(retry.ms > 0)) return '';
  return retryLeft() > 0 ? `あと約${retryMinutes()}分` : 'もう一度試せます';
}
const RL_PREWARM = 'Cloudflareが新しい接続を一時的に受け付けていません。';
function rlPrewarmText() {
  if (!(retry.ms > 0)) return RL_PREWARM;
  return RL_PREWARM + (retryLeft() > 0 ? `あと約${retryMinutes()}分で試せます。` : 'もう一度試せます。');
}
function rlMessageText() {
  const line = retryLine();
  return MSG.relayErr.tunnel_rate_limited + (line ? '\n' + line : '');
}
function tickCountdown() {
  const msgEl = document.getElementById('entry-msg');
  if (msgEl && msgEl.dataset.rl === '1') setText(msgEl, rlMessageText() + (msgEl.dataset.note ? ' ' + msgEl.dataset.note : ''));
  const pl = document.getElementById('prewarm-line');
  if (pl && pl.dataset.state === 'failed' && pl.dataset.reason === 'tunnel_rate_limited') setText(pl, rlPrewarmText());
  if (typeof prog.remaining === 'number') {
    for (const el of document.querySelectorAll('.step-count')) setText(el, `あと約${secLeft(prog)}秒`);
  }
  const line = document.getElementById('prewarm-line');
  if (line && line.dataset.state === 'preparing') setText(line, warmText());
}
setInterval(tickCountdown, 250);

function keyModeText(km) {
  if (!km) return '';
  const m = /^(\d+)k$/i.exec(km);
  return m ? `${m[1]}KEYS` : String(km).toUpperCase();
}

/* ============================================================
 * ページ本体
 * ============================================================ */

function boot() {
  const $ = (id) => document.getElementById(id);
  const screens = ['lost', 'entry', 'room', 'play', 'result', 'aroom', 'aplay', 'aresult'];
  const focusTarget = { entry: 'in-name', room: 'round-title', play: 'play-title', result: 'result-title', lost: null,
    aroom: 'ar-code', aplay: 'ap-title', aresult: 'aq-title' };

  const boardRoom = createBoard($('board-room'));
  const boardPlay = createBoard($('board-play'));
  const boardResult = createBoard($('board-result'));
  const graph = createGraph($('graph-play'));
  const pf = new Playfield($('pf-canvas'));

  let state = null;
  let linkUp = false;
  let lostTimer = 0;
  let lost = false;
  let screen = null;
  let lastRoundKey = '';
  let entryNote = '';
  let configNoticeShown = false;
  const sigs = new Map();

  const reportEntry = createReport($('report-entry'), (o) => conn?.send(o), 're');
  const reportRoom = createReport($('report-room'), (o) => conn?.send(o), 'rr');
  const entrySteps = createSteps($('entry-progress'));
  const waitSteps = createSteps($('wait-progress'));

  let conn = null;
  const send = (o) => conn?.send(o);

  const demoName = new URLSearchParams(location.search).get('demo');
  if (demoName) { $('demo-tag').hidden = false; setText($('demo-tag'), `デモ表示（${demoName}）`); }

  /* ---- 画面の切り替え ---- */
  function pickScreen(s) {
    if (lost) return 'lost';
    if (!s) return 'blank';
    if (!s.room) return 'entry';
    const ph = s.room.round?.phase || 'idle';
    // アリーナの部屋（room.arena がある）だけ、アリーナの画面にする。1対1の画面は変えない。
    if (s.room.arena) {
      // 開始の合図のあとに入った人は、このラウンドのスコアを持たない。部屋の画面で終わるのを待つ。
      const none = !!s.room.round?.scores_hidden;
      if (ph === 'countdown' || ph === 'playing') return none ? 'aroom' : 'aplay';
      if (ph === 'finished') return none ? 'aroom' : 'aresult';
      return 'aroom';
    }
    if (ph === 'countdown' || ph === 'playing') return 'play';
    if (ph === 'finished') return 'result';
    return 'room';
  }

  function render() {
    const want = pickScreen(state);
    if (want !== screen) {
      screen = want;
      for (const n of screens) $('screen-' + n).hidden = n !== want;
      document.body.dataset.screen = want;
      pf.setActive(want === 'play');
      const ft = focusTarget[want];
      const ae = document.activeElement;
      if (ft && (!ae || ae === document.body)) $(ft).focus({ preventScroll: true });
    }
    if (!state) return;
    renderStatus(state);
    if (want === 'entry') renderEntry(state);
    else if (want === 'room') renderRoom(state);
    else if (want === 'play') renderPlay(state);
    else if (want === 'result') renderResult(state);
    else if (want === 'aroom') renderARoom(state);
    else if (want === 'aplay') renderAPlay(state);
    else if (want === 'aresult') renderAResult(state);

    if (state.config_save_error && !configNoticeShown) {
      configNoticeShown = true;
      entryNote = '設定を保存できませんでした。';
    }
  }

  /* ---- 下端の状態 ---- */
  function renderStatus(s) {
    setText($('st-link'), s.link === 'connected' ? MSG.linkOn : MSG.linkOff);
    let relay = '';
    if (s.relay === 'error') relay = relayErrorText(s.relay_error) || relayErrorText('unreachable');
    else if (s.relay === 'connecting') relay = MSG.relayConnecting;
    setText($('st-relay'), screen === 'entry' ? '' : relay);
    setText($('st-ver'), s.version ? `バージョン ${s.version}` : '');
  }

  /* ---- コピー ---- */
  const copyStatus = $('copy-status');
  const copyTimers = new Map();
  function selectContents(el) {
    const sel = window.getSelection();
    const r = document.createRange();
    r.selectNodeContents(el);
    sel.removeAllRanges();
    sel.addRange(r);
  }
  async function copyInvite(btn, srcEl, text) {
    let ok = false;
    try {
      if (navigator.clipboard?.writeText) { await navigator.clipboard.writeText(text); ok = true; }
    } catch { /* 下の手段へ */ }
    if (!ok) {
      try { selectContents(srcEl); ok = document.execCommand('copy'); } catch { ok = false; }
    }
    if (!ok) { try { selectContents(srcEl); } catch { /* 何もしない */ } }
    setText(btn, ok ? MSG.copied : MSG.copySelected);
    setText(copyStatus, ok ? MSG.copied : MSG.copySelectedHint);
    clearTimeout(copyTimers.get(btn));
    copyTimers.set(btn, setTimeout(() => { setText(btn, MSG.copy); setText(copyStatus, ''); }, 1500));
  }
  $('btn-copy').addEventListener('click', (e) => copyInvite(e.currentTarget, $('invite-str'), $('invite-str').textContent));
  $('btn-copy2').addEventListener('click', (e) => copyInvite(e.currentTarget, $('invite-mini-str'), $('invite-mini-str').textContent));

  /* ---- 入口 ---- */
  const inName = $('in-name'), inRelay = $('in-relay'), inPublic = $('in-public'), inTunnel = $('in-tunnel'), inCode = $('in-code');
  const adv = $('adv');
  const defaultNamePlaceholder = inName.getAttribute('placeholder') || '';
  let advOpenedFor = '';
  // 編集した欄だけを送る。触っていない欄（空のままの欄を含む）は送らない。
  // この画面で「部屋を作る」を押した（部屋ができたら招待コードを1回だけコピーする）。
  let createdHere = false;
  const inPrewarm = $('in-prewarm');
  const inSide = $('in-side');
  const inCapacity = $('in-capacity');
  const inPubRelay = $('in-pubrelay'), inReports = $('in-reports'), inAutoFlow = $('in-autoflow');
  const dirty = { name: false, side: false, capacity: false, relay_url: false, public_url: false, tunnel: false, prewarm: false, public_relay: false, reports: false, auto_flow: false };
  const fieldOf = { name: inName, side: inSide, capacity: inCapacity, relay_url: inRelay, public_url: inPublic, tunnel: inTunnel, prewarm: inPrewarm, public_relay: inPubRelay, reports: inReports, auto_flow: inAutoFlow };
  const boolKeys = new Set(['prewarm', 'public_relay', 'auto_flow']);
  const valueOf = (key) => key === 'tunnel' ? (inTunnel.checked ? 'auto' : 'off')
    : key === 'reports' ? (inReports.checked ? 'on' : 'off')
    : key === 'capacity' ? (parseInt(inCapacity.value, 10) || 2)
    : boolKeys.has(key) ? fieldOf[key].checked : fieldOf[key].value.trim();
  // 記録の許可が "ask" のあいだは、どちらの値にも一致させない（チェックを外したときも "off" を送る）。
  const serverValue = (s, key) => key === 'tunnel' ? (s.config?.tunnel === 'off' ? 'off' : 'auto')
    : key === 'prewarm' ? s.config?.prewarm !== false
    : key === 'public_relay' ? s.config?.public_relay !== false
    : key === 'auto_flow' ? s.config?.auto_flow !== false
    : key === 'reports' ? (s.reports?.consent ?? 'ask')
    : key === 'capacity' ? (Number(s.config?.capacity) || 2)
    : key === 'side' ? (s.config?.side === '2p' ? '2p' : '1p') : (s.config?.[key] ?? '');
  const syncPrewarmBox = (s) => {
    // トンネルを使わないとき、先行準備は何もしない。
    inPrewarm.disabled = !inTunnel.checked || s.tunnel_available === false;
  };

  // 人数の選択（docs/battle-arena.md 14.2）。中継がアリーナに対応していないと分かっているときは、2人だけにする。
  let capLocked = null;
  function syncCapacity(s) {
    const locked = s.arena_relay === 'no';
    if (locked !== capLocked) {
      capLocked = locked;
      const max = locked ? 2 : 8;
      inCapacity.replaceChildren(...Array.from({ length: max - 1 }, (_, i) => {
        const n = i + 2;
        return h('option', { value: String(n), text: n === 2 ? '2人（1対1）' : `${n}人` });
      }));
      if (locked) inCapacity.value = '2';
    }
    inCapacity.disabled = locked;
    setText($('capacity-hint'), locked
      ? 'この中継サーバーでは、3人以上の部屋は作れません。'
      : '3人以上にすると、アリーナの部屋になります。あとから人数は変えられません。');
  }

  let autoJoinCheck = () => {};
  function renderEntry(s) {
    syncCapacity(s);
    // 利用者が編集するまでは、サーバーの値をそのまま入力欄へ反映する。
    for (const key of Object.keys(dirty)) {
      const server = serverValue(s, key);
      if (dirty[key]) { if (valueOf(key) === server) dirty[key] = false; }
      else if (key === 'tunnel') inTunnel.checked = server === 'auto';
      else if (key === 'reports') inReports.checked = server === 'on';
      else if (key === 'capacity') { if (!capLocked && inCapacity.value !== String(server)) inCapacity.value = String(server); }
      else if (boolKeys.has(key)) fieldOf[key].checked = server;
      else if (fieldOf[key].value !== server) fieldOf[key].value = server;
    }
    // 名前の欄が空のとき、BMZのプロファイル名を薄く出す（空のままなら対戦中の名前になる）。
    inName.placeholder = s.bmz_player_name ? s.bmz_player_name + MSG.bmzNameSuffix : defaultNamePlaceholder;
    $('tunnel-miss').hidden = s.tunnel_available !== false;
    $('prewarm-field').hidden = !(s.config && 'prewarm' in s.config);
    syncPrewarmBox(s);

    // 「部屋を作る」の下の1行。情報だけで、ボタンはいつでも押せる。
    // 公開サーバーの確認が先で、つながらないとき（unreachable）だけ、接続の用意の状態を出す。
    const pr = s.public_relay?.state || 'off';
    const pw = s.prewarm?.state;
    const line = $('prewarm-line');
    const pubLine = pr === 'checking' ? MSG.publicChecking : pr === 'ok' ? MSG.prewarmReady : pr === 'too_old' ? MSG.publicTooOld : '';
    if (pubLine) {
      line.dataset.state = pr === 'ok' ? 'ready' : 'public';
      line.dataset.reason = '';
      line.hidden = false;
      setText(line, pubLine);
    } else {
    line.dataset.state = pw || '';
    line.hidden = !(pw === 'preparing' || pw === 'ready' || pw === 'failed');
    if (pw === 'preparing') {
      const r = s.prewarm.progress?.remaining_ms;
      warm.remaining = typeof r === 'number' ? r : null;
      warm.at = prog.at;
      setText(line, warmText());
    } else if (pw === 'ready') setText(line, MSG.prewarmReady);
    else if (pw === 'failed') {
      line.dataset.reason = s.prewarm.reason || '';
      setText(line, s.prewarm.reason === 'tunnel_rate_limited' ? rlPrewarmText() : MSG.prewarmFailed);
    }
    }
    const rlRelay = s.relay === 'error' && s.relay_error === 'tunnel_rate_limited';
    const rlWarm = pw === 'failed' && s.prewarm.reason === 'tunnel_rate_limited';
    $('rl-hint').hidden = !(rlRelay || rlWarm);

    const preparing = s.relay === 'preparing';
    const working = preparing || s.relay === 'connecting';
    const rp = working && s.relay_progress && typeof s.relay_progress === 'object' ? s.relay_progress : null;
    for (const el of [$('btn-create'), $('btn-join'), inCode]) el.disabled = preparing;
    const status = $('entry-status');
    status.classList.toggle('preparing', preparing && !rp);
    setText(status, preparing ? MSG.preparing : s.relay === 'connecting' ? (rp ? MSG.joining : MSG.relayConnecting) : '');
    if (rp) entrySteps.update(rp); else entrySteps.hide();
    $('fallback-line').hidden = !(preparing && (pr === 'unreachable' || pr === 'too_old'));

    // 公開サーバーを持たないビルドでは、公開サーバーと記録の項目を出さない。
    const avail = !!s.reports?.available;
    $('pubrelay-field').hidden = !avail;
    $('reports-field').hidden = !avail;
    $('consent').hidden = !(avail && s.reports.consent === 'ask');
    const up = s.public_relay?.update;
    const upUrl = up && typeof up.download_url === 'string' && up.download_url.startsWith('https://') ? up.download_url : '';
    const upSig = JSON.stringify([!!up, upUrl]);
    const upEl = $('update-line');
    if (sigs.get(upEl) !== upSig) {
      sigs.set(upEl, upSig);
      // 入手先は文字として出す（HTMLとして解釈しない）。https の場合だけ押せる。
      upEl.replaceChildren(...(up ? [MSG.updateAvail, upUrl ? ' ' : null,
        upUrl ? h('a', { href: upUrl, target: '_blank', rel: 'noopener noreferrer', text: upUrl }) : null] : []).filter((x) => x !== null));
    }
    upEl.hidden = !up;
    const notice = typeof s.public_relay?.notice === 'string' ? s.public_relay.notice : '';
    setText($('notice-line'), notice);
    $('notice-line').hidden = !notice;
    reportEntry.update(s);

    const msgEl = $('entry-msg');
    msgEl.dataset.rl = rlRelay ? '1' : '';
    msgEl.dataset.note = entryNote || '';
    const parts = [];
    if (rlRelay) parts.push(rlMessageText());
    else if (s.relay === 'error') parts.push(relayErrorText(s.relay_error) || relayErrorText('unreachable'));
    if (entryNote) parts.push(entryNote);
    setText(msgEl, parts.join(' '));

    // トンネルの失敗は設定を見直す手がかりなので、一度だけ「詳しい設定」を開く。
    const openFor = s.relay === 'error' && (s.relay_error === 'tunnel_failed' || s.relay_error === 'tunnel_rate_limited') ? s.relay_error : '';
    if (openFor) {
      if (advOpenedFor !== openFor) { advOpenedFor = openFor; adv.open = true; }
    } else advOpenedFor = '';
    if (s.relay === 'error') createdHere = false;
    autoJoinCheck();
  }
  const commitConfig = () => {
    const msg = { type: 'set_config' };
    let any = false;
    for (const key of Object.keys(dirty)) {
      if (dirty[key]) { msg[key] = valueOf(key); any = true; }
    }
    if (any) send(msg);
  };
  for (const key of Object.keys(dirty)) {
    const el = fieldOf[key];
    el.addEventListener(el.type === 'checkbox' ? 'change' : 'input', () => { dirty[key] = true; });
    el.addEventListener('change', commitConfig);
  }
  inTunnel.addEventListener('change', () => syncPrewarmBox(state || {}));
  $('consent-yes').addEventListener('click', () => send({ type: 'set_config', reports: 'on' }));
  $('consent-no').addEventListener('click', () => send({ type: 'set_config', reports: 'off' }));
  $('consent-more').addEventListener('click', (e) => {
    const box = $('consent-detail');
    box.hidden = !box.hidden;
    e.currentTarget.setAttribute('aria-expanded', String(!box.hidden));
  });
  $('btn-create').addEventListener('click', () => {
    entryNote = '';
    createdHere = true;
    commitConfig();
    // 人数は選択の値をそのまま送る（1対1の2人も同じ）。
    send({ type: 'create_room', capacity: capLocked ? 2 : (parseInt(inCapacity.value, 10) || 2) });
  });
  const join = () => {
    entryNote = '';
    const code = inCode.value.trim();   // 招待コードは加工せず、そのまま送る
    if (!code) { setText($('entry-msg'), MSG.codeEmpty); inCode.focus(); return; }
    joinWasBare = !code.includes('#');
    autoJoinSent = code;
    createdHere = false;
    commitConfig();
    send({ type: 'join_room', code });
  };
  $('btn-join').addEventListener('click', join);
  inCode.addEventListener('keydown', (e) => { if (e.key === 'Enter') join(); });
  // 完成した招待コード（部屋コード6文字、または ws(s):// で始まり # のあとが部屋コード）が入ったら、そのまま入る。
  const ROOM_CODE_RE = '[ABCDEFGHJKMNPQRSTUVWXYZ23456789]{6}';
  const completeInvite = (v) => new RegExp(`^${ROOM_CODE_RE}$`, 'i').test(v) || new RegExp(`^wss?://[^\s#]+#${ROOM_CODE_RE}$`, 'i').test(v);
  let autoJoinSent = '';
  const maybeAutoJoin = () => {
    const v = inCode.value.trim();
    if (!completeInvite(v)) { autoJoinSent = ''; return; }
    if (v === autoJoinSent || $('btn-join').disabled) return;
    join();
  };
  inCode.addEventListener('input', maybeAutoJoin);
  autoJoinCheck = maybeAutoJoin;

  /* ---- 譜面の表示 ---- */
  function renderChart(el, chart, who) {
    const sig = JSON.stringify([chart, who]);
    if (sigs.get(el) === sig) return;
    sigs.set(el, sig);
    el.className = 'chart' + (who ? ' ' + who : '');
    if (!chart) { el.replaceChildren(); return; }
    const title = h('div', { class: 'chart-title', text: chart.title || '' });
    title.title = [chart.title, chart.subtitle].filter(Boolean).join(' ');
    const meta = [
      chart.key_mode ? h('span', { text: keyModeText(chart.key_mode) }) : null,
      chart.level !== null && chart.level !== undefined ? h('span', { text: `☆${chart.level}` }) : null,
    ].filter(Boolean);
    el.replaceChildren(...[
      title,
      chart.subtitle ? h('div', { class: 'chart-sub', text: chart.subtitle }) : null,
      chart.artist ? h('div', { class: 'chart-artist', text: chart.artist }) : null,
      meta.length ? h('div', { class: 'chart-meta' }, ...meta) : null,
    ].filter(Boolean));
  }

  function verdictWord(w) { return w === 'me' ? '勝ち' : w === 'peer' ? '負け' : w === 'draw' ? '引き分け' : ''; }

  function renderHistory(el, room) {
    const hist = room.history || [];
    const sig = JSON.stringify(hist);
    if (sigs.get(el) !== sig) {
      sigs.set(el, sig);
      el.replaceChildren(...hist.map((r) => {
        const word = verdictWord(r.winner);
        return h('li', null,
          h('span', { class: 'h-n', text: r.number }),
          h('span', { class: 'h-t', text: r.chart?.title || '', title: r.chart?.title || '' }),
          h('span', { class: 'h-s', text: `${r.me_ex ?? 0} ${MINUS} ${r.peer_ex ?? 0}` }),
          h('span', { class: 'h-r ' + (r.winner === 'me' ? 'win' : r.winner === 'peer' ? 'lose' : 'draw'), text: word }));
      }));
    }
    el.hidden = hist.length === 0;
  }

  /* ---- 部屋 ---- */
  const setArrange = $('set-arrange'), setPick = $('set-pick'), setRounds = $('set-rounds'), setSide = $('set-side');
  const setAutoFlow = $('set-autoflow');
  const bPropose = $('btn-propose'), bCancel = $('btn-cancel'), bReady = $('btn-ready');

  let copiedRoom = '';
  function renderRoom(s) {
    const room = s.room;
    const round = room.round || {};
    const phase = round.phase || 'idle';
    const peerName = room.peer?.name || '相手';
    const mePicker = room.picker === 'me';
    boardRoom.update(room);

    setText($('round-title'), `第${round.number ?? 1}ラウンド` + (room.settings?.rounds ? `（全${room.settings.rounds}ラウンド）` : ''));
    setText($('picker-text'), room.peer ? `選曲: ${mePicker ? 'あなた' : peerName}` : '');

    const hasPeer = !!room.peer;
    const invite = typeof room.invite === 'string' && room.invite ? room.invite : '';
    const working = (s.relay === 'preparing' || s.relay === 'connecting') && !invite;
    const rp = working && s.relay_progress && typeof s.relay_progress === 'object' ? s.relay_progress : null;
    const preparing = s.relay === 'preparing' && !invite;
    $('wait-block').hidden = hasPeer;
    const pubCode = room.invite_scope === 'public_relay';
    const prr = s.public_relay?.state || 'off';
    $('wait-fallback').hidden = !(preparing && (prr === 'unreachable' || prr === 'too_old'));
    if (!hasPeer) {
      const wait = $('wait-text');
      wait.classList.toggle('preparing', preparing && !rp);
      if (rp) waitSteps.update(rp); else waitSteps.hide();
      if (preparing || invite || rp) {
        sigs.delete(wait);
        setText(wait, preparing ? MSG.preparing : rp ? MSG.joining : pubCode ? MSG.waitCode : MSG.waitInvite);
      } else {
        const sig = 'wait' + room.code;
        if (sigs.get(wait) !== sig) {
          sigs.set(wait, sig);
          wait.replaceChildren('相手が入るのを待っています。コード ', h('strong', { text: room.code }), ' を伝えてください。');
        }
      }
      $('invite-box').hidden = !invite;
      if (invite) setText($('invite-str'), invite);
      if (invite && createdHere && room.role === 'host') {
        createdHere = false;
        copiedRoom = '';
        const code = room.code;
        try {
          navigator.clipboard?.writeText(invite).then(() => { copiedRoom = code; if (state) render(); }, () => {});
        } catch { /* 何も出さない */ }
      }
      const copiedNote = $('copy-note');
      copiedNote.hidden = !(invite && copiedRoom === room.code);
      if (!copiedNote.hidden) setText(copiedNote, MSG.copiedForPeer);
      $('invite-str').classList.toggle('code', pubCode);
      const lan = !!invite && room.invite_scope === 'lan';
      $('lan-note').hidden = !lan;
      if (lan) setText($('lan-note'), MSG.lanNote);
    }
    $('invite-mini').hidden = !(hasPeer && invite);
    if (hasPeer && invite) setText($('invite-mini-str'), invite);
    setText($('invite-mini-label'), pubCode ? '部屋コード' : '招待コード');
    reportRoom.update(s);

    const showChart = hasPeer;
    $('chart-block').hidden = !showChart;
    let chart = null, who = '', note = '', msg = '';
    if (showChart) {
      if (phase === 'idle') {
        chart = room.candidate;
        who = mePicker ? 'mine' : 'theirs';
        if (mePicker) note = chart ? 'BMZで選んでいる譜面です。' : '';
        else note = chart ? `${peerName}が選んでいる譜面です。` : '';
        if (!chart) msg = mePicker ? 'BMZの選曲画面で、対戦したい曲を選んでください。' : `${peerName}が曲を選んでいます。`;
      } else {
        chart = round.chart;
        who = mePicker ? 'mine' : 'theirs';
        note = mePicker ? 'この曲で対戦します。' : `${peerName}がこの曲を提案しています。`;
        const hm = round.have?.me, hp = round.have?.peer;
        if (phase === 'proposed') {
          const bad = [];
          if (hm === false) bad.push(MSG.meMissing);
          if (hp === false) bad.push(MSG.peerMissing);
          if (bad.length) {
            msg = bad.join(' ') + (mePicker ? ' 提案を取り下げて、別の曲を選んでください。' : ' 提案が取り下げられるのを待っています。');
          } else msg = 'お互いのBMZに譜面があるか確認しています。';
        }
      }
    }
    renderChart($('chart-body'), chart, who);
    $('chart-body').hidden = !chart;
    setText($('chart-note'), note);
    setText($('chart-msg'), msg);

    const rl = $('ready-list');
    rl.hidden = phase !== 'confirm';
    if (phase === 'confirm') {
      const row = (el, name, on) => {
        const sig = name + on;
        if (sigs.get(el) === sig) return;
        sigs.set(el, sig);
        el.replaceChildren(h('span', { class: 'who', text: name }), h('span', { class: on ? 'on' : 'off', text: on ? '準備OK' : 'まだです' }));
      };
      row($('ready-me'), room.me?.name || 'あなた', !!round.ready?.me);
      row($('ready-peer'), peerName, !!round.ready?.peer);
    }

    const se = round.start_error;
    $('start-msg').hidden = !se;
    setText($('start-msg'), se ? (MSG.startErr[se] || 'BMZで譜面を開始できませんでした。') : '');

    bPropose.hidden = !(hasPeer && phase === 'idle' && mePicker);
    bPropose.disabled = !room.candidate;
    bCancel.hidden = !(hasPeer && mePicker && (phase === 'proposed' || phase === 'confirm'));
    const showReady = hasPeer && phase === 'confirm';
    bReady.hidden = !showReady;
    if (showReady) {
      const on = !!round.ready?.me;
      setText(bReady, on ? '準備を取り消す' : '準備OK');
      bReady.classList.toggle('primary', !on);
    }
    // 配置オプションが対戦で使えないとき: 準備OKを出せない（docs/battle.md 20.6.1）
    const blocked = typeof room.ready_blocked === 'string' && room.ready_blocked !== '';
    bReady.disabled = blocked;
    $('ready-blocked').hidden = !(hasPeer && blocked);
    if (hasPeer && blocked) setText($('ready-blocked'), blockedMsg(room.ready_blocked));

    const showHint = showReady && !mePicker && !round.ready?.me;
    $('auto-note').hidden = !showHint;
    if (showHint) setText($('auto-note'), MSG.readyHint);
    if (document.activeElement !== setAutoFlow) setAutoFlow.checked = s.config?.auto_flow !== false;

    // 設定（ホストだけ変更可）
    const host = room.role === 'host';
    const st = room.settings || {};
    const syncSel = (sel, val) => { if (document.activeElement !== sel && sel.value !== val) sel.value = val; };
    ensureOption(setRounds, String(st.rounds ?? 3), String(st.rounds ?? 3));
    // 相手とプレイヤーの種類が違うときは、配置を「各自の設定」に固定する。
    // ただし全員がLR2の種で揃えられる部屋（lr2_seed_room）では、RANDOMまでを選べる（docs/battle.md 20.3）。
    const lr2 = !!room.lr2_seed_room;
    const mixed = !!room.mixed_engine && !lr2;
    if (mixed) setArrange.value = '';
    else syncSel(setArrange, st.arrange ?? '');
    syncSel(setPick, st.pick || 'alternate');
    syncSel(setRounds, String(st.rounds ?? 3));
    for (const sel of [setArrange, setPick, setRounds]) sel.disabled = !host;
    if (mixed) setArrange.disabled = true;
    const sNote = sRandomRoomNote(room, st.arrange);
    $('arrange-note').hidden = !(mixed || sNote);
    if (mixed) setText($('arrange-note'), MSG.mixedArrange);
    else if (sNote) setText($('arrange-note'), sNote);
    $('settings-note').hidden = host;
    // プレイする側は、各自が自分の分を変えられる（次のラウンドから効く）。
    syncSel(setSide, s.config?.side === '2p' ? '2p' : '1p');

    // 2人の側と配置オプション（提案〜準備のあいだ）。不明な配置は出さない。
    const sideLine = $('player-line');
    const showPlayers = hasPeer && (phase === 'proposed' || phase === 'confirm');
    sideLine.hidden = !showPlayers;
    if (showPlayers) setText(sideLine, `あなた ${playerText(room.me)} ／ 相手 ${playerText(room.peer)}`);
    $('arrange-differs').hidden = !(showPlayers && room.arrange_differs);
    $('side-unsupported').hidden = !room.side_unsupported;

    renderHistory($('history'), room);
    setText($('code-text'), `部屋コード ${room.code}`);
  }

  /** 「1P側・RANDOM」。配置が不明なら側だけ。 */
  function playerText(p) {
    const side = p?.side === '2p' ? '2P側' : '1P側';
    const a = typeof p?.arrange === 'string' ? p.arrange : '';
    return a ? `${side}・${a === 'off' ? '正規' : a.toUpperCase()}` : side;
  }
  setSide.addEventListener('change', () => send({ type: 'set_config', side: setSide.value }));

  function ensureOption(sel, value, label) {
    for (const o of sel.options) if (o.value === value) return;
    sel.append(h('option', { value, text: label }));
  }

  const pushSettings = () => send({
    type: 'set_settings',
    arrange: setArrange.value || null,
    pick: setPick.value,
    rounds: parseInt(setRounds.value, 10) || 0,
  });
  for (const sel of [setArrange, setPick, setRounds]) sel.addEventListener('change', pushSettings);

  bPropose.addEventListener('click', () => send({ type: 'propose', ready: true }));
  setAutoFlow.addEventListener('change', () => send({ type: 'set_config', auto_flow: setAutoFlow.checked }));
  bCancel.addEventListener('click', () => send({ type: 'cancel' }));
  bReady.addEventListener('click', () => send({ type: 'ready', ready: !state?.room?.round?.ready?.me }));
  $('btn-leave').addEventListener('click', () => send({ type: 'leave_room' }));
  $('btn-leave2').addEventListener('click', () => send({ type: 'leave_room' }));
  $('btn-next').addEventListener('click', () => send({ type: 'next_round' }));

  /* ---- 対戦中 ---- */
  const speed = $('speed');
  let speedTimer = 0;
  speed.addEventListener('input', () => {
    const v = Math.round(parseFloat(speed.value) * 10) / 10;
    pf.setSpeed(v);
    setText($('speed-val'), v.toFixed(1));
    clearTimeout(speedTimer);
    speedTimer = setTimeout(() => send({ type: 'set_config', note_speed: v }), 120);
  });

  // 時間差の表示は、ちらつかないように最大で毎秒2回だけ更新する。
  const offEl = $('offset-note');
  let offLatest = null, offAt = 0, offTimer = 0;
  function offsetApply() {
    offTimer = 0;
    offAt = performance.now();
    if (offLatest === null) { offEl.hidden = true; return; }
    const sec = Math.abs(offLatest) / 1000;
    setText(offEl, sec < 0.05 ? '相手との時間差 ほぼなし' : `相手との時間差 約${(Math.round(sec * 10) / 10).toFixed(1)}秒`);
    offEl.hidden = false;
  }
  function offsetShow(ms) {
    offLatest = ms;
    if (ms === null) { clearTimeout(offTimer); offTimer = 0; offsetApply(); return; }
    const wait = 500 - (performance.now() - offAt);
    if (offEl.hidden || wait <= 0) { clearTimeout(offTimer); offsetApply(); }
    else if (!offTimer) offTimer = setTimeout(offsetApply, wait);
  }

  // スコアの遅れ（相手の判定が届くまでの時間の中央値）。時間差と同じく、毎秒2回までしか更新しない。
  function lagNote(el) {
    let latest = null, at = 0, timer = 0;
    const apply = () => {
      timer = 0;
      at = performance.now();
      if (!latest) { el.hidden = true; return; }
      const sec = Math.max(0, latest.median) / 1000;
      setText(el, sec < 0.01 ? 'スコアの遅れ ほぼなし' : `スコアの遅れ 約${(Math.round(sec * 100) / 100).toFixed(2)}秒`);
      el.hidden = false;
    };
    return (lag) => {
      latest = lag && typeof lag.median === 'number' ? lag : null;
      if (!latest) { clearTimeout(timer); timer = 0; apply(); return; }
      const wait = 500 - (performance.now() - at);
      if (el.hidden || wait <= 0) { clearTimeout(timer); apply(); }
      else if (!timer) timer = setTimeout(apply, wait);
    };
  }
  const showLag = lagNote($('lag-note'));
  const showApLag = lagNote($('ap-lag'));

  /** ルールの違いを1行ずつ出す。違いがなければ空にする。 */
  function renderRules(el, round) {
    const lines = ruleLines(round);
    const sig = JSON.stringify(lines);
    if (sigs.get(el) !== sig) {
      sigs.set(el, sig);
      el.replaceChildren(...lines.map((t) => h('p', { class: 'msg warn', text: t })));
    }
    el.hidden = lines.length === 0;
  }

  function renderPlay(s) {
    const room = s.room, round = room.round || {};
    const key = `${room.code}#${round.number}`;
    if (key !== lastRoundKey) {
      if (lastRoundKey) pf.reset();   // 新しいラウンド。譜面は opp_play_start で届き直す
      lastRoundKey = key;
    }
    boardPlay.update(room);
    const holding = !!round.start_ready && (round.countdown_ms ?? 0) <= 0;   // 数え終わって開始待ち
    const cd = round.phase === 'countdown' && !holding ? Math.max(1, Math.ceil((round.countdown_ms ?? 0) / 1000)) : null;
    graph.update(round, cd);

    setText($('play-chart'), round.chart?.title || '');
    $('play-chart').title = round.chart?.title || '';
    const lay = $('play-layout');
    lay.classList.toggle('differs', round.same_layout === false);
    setText(lay, round.same_layout === true ? (round.same_layout_mirrored ? MSG.sameLayoutFlipped : '同じ配置') : round.same_layout === false ? '配置が違います。' : '');
    // 開始待ち（カウントダウンの後、両方の読み込みが終わるまで）
    const sr = round.start_ready && typeof round.start_ready === 'object' ? round.start_ready : null;
    const waiting = !!sr && !round.me?.playing && !round.me?.final
      && (round.phase === 'playing' || (round.phase === 'countdown' && (round.countdown_ms ?? 0) <= 0));
    $('start-wait').hidden = !waiting;
    if (waiting) {
      const both = !!sr.me && !!sr.peer;
      setText($('sw-head'), both ? 'まもなく始まります' : '読み込みを待っています');
      const row = (el, name, on) => {
        const sig = name + on;
        if (sigs.get(el) === sig) return;
        sigs.set(el, sig);
        el.className = on ? 'done' : 'current';
        el.replaceChildren(h('span', { class: 'step-mark', 'aria-hidden': 'true' }),
          h('span', { class: 'step-text' }, h('span', { class: 'sw-name', text: name }), h('span', { class: 'sw-state', text: on ? '準備できました' : '読み込み中' })));
      };
      row($('sw-me'), room.me?.name || 'あなた', !!sr.me);
      row($('sw-peer'), room.peer?.name || '相手', !!sr.peer);
    }
    offsetShow(round.phase === 'playing' && typeof round.start_offset_ms === 'number' ? round.start_offset_ms : null);
    showLag(round.phase === 'playing' ? round.judge_lag_ms : null);
    let msg = '';
    if (waiting) msg = '';
    else if (round.phase === 'countdown') msg = 'まもなく始まります。BMZが自動で譜面を開きます。';
    else if (round.me?.final && !round.peer?.final) msg = '相手の結果を待っています。';
    else if (!round.me?.playing && !round.me?.final) {
      msg = round.manual_start
        ? `${appLabel(s.player_app) || 'プレイヤー'}で、この曲を始めてください。`
        : 'BMZで譜面が始まるのを待っています。';
    }
    setText($('play-msg'), msg);
    renderRules($('play-rules'), round);

    const ns = s.config?.note_speed ?? 1;
    if (document.activeElement !== speed && Math.abs(parseFloat(speed.value) - ns) > 0.001) {
      speed.value = ns;
      pf.setSpeed(ns);
      setText($('speed-val'), (Math.round(ns * 10) / 10).toFixed(1));
    }
  }

  /* ---- ラウンド結果 ---- */
  const JN = ['PGREAT', 'GREAT', 'GOOD', 'BAD', 'POOR', '空POOR'];
  function renderResult(s) {
    const room = s.room, round = room.round || {};
    const me = round.me || {}, peer = round.peer || {};
    boardResult.update(room);
    const settings = room.settings || {};
    const w = room.wins || { me: 0, peer: 0, draws: 0 };
    const total = (w.me | 0) + (w.peer | 0) + (w.draws | 0);
    const match = settings.rounds > 0 && total >= settings.rounds;

    $('match-box').hidden = !match;
    if (match) {
      setText($('match-title'), '試合の結果');
      const mw = w.me > w.peer ? 'me' : w.me < w.peer ? 'peer' : 'draw';
      const verdict = $('match-verdict');
      setText(verdict, mw === 'me' ? 'あなたの勝ち' : mw === 'peer' ? `${room.peer?.name || '相手'}の勝ち` : '引き分け');
      verdict.className = 'verdict ' + mw;
      setText($('match-sub'), `${w.me}勝 ${w.peer}敗` + (w.draws ? ` ${w.draws}引き分け` : '') + `で、${settings.rounds}ラウンドが終わりました。`);
    }

    setText($('result-title'), `第${round.number ?? 1}ラウンドの結果`);
    const v = $('result-verdict');
    setText(v, verdictWord(round.winner));
    v.className = 'verdict ' + (round.winner || '');
    const dx = (me.ex ?? 0) - (peer.ex ?? 0);
    setText($('result-diff'), `${round.chart?.title || ''}　EXスコア差 ${fmtDiff(dx)}`);
    renderRules($('result-rules'), round);

    const th = (el, name) => { setText(el, name); el.title = name; };
    th($('rt-me'), room.me?.name || 'あなた');
    th($('rt-peer'), room.peer?.name || '相手');

    const rows = [
      ['EX', me.ex ?? 0, peer.ex ?? 0, 'ex'],
      ['スコアレート', fmtRate(me.ex ?? 0, me.max_ex ?? 0), fmtRate(peer.ex ?? 0, peer.max_ex ?? 0), ''],
      ...JN.map((n, i) => [n, me.counts?.[i] ?? 0, peer.counts?.[i] ?? 0, '']),
      ['最大コンボ', me.max_combo ?? 0, peer.max_combo ?? 0, ''],
      ['BP', me.bp ?? 0, peer.bp ?? 0, ''],
    ];
    const sig = JSON.stringify(rows);
    const tb = $('rt-body');
    if (sigs.get(tb) !== sig) {
      sigs.set(tb, sig);
      tb.replaceChildren(...rows.map(([label, a, b, cls]) =>
        h('tr', { class: cls },
          h('th', { scope: 'row', text: label }),
          h('td', { class: 'me', text: a }),
          h('td', { class: 'peer', text: b }))));
    }
    renderHistory($('history-result'), room);
  }

  /* ============================================================
   * アリーナ（3人以上の部屋）。room.arena があるときだけ使う（docs/battle-arena.md 14）。
   * 順位・比べる相手・差・同じ位置のEXは、state の値をそのまま出す。
   * ============================================================ */
  const arenaRunning = (phase) => phase === 'countdown' || phase === 'playing' || phase === 'finished';
  const aSync = (sel, val) => { if (document.activeElement !== sel && sel.value !== val) sel.value = val; };
  const swatch = (color) => h('span', { class: 'a-sw', style: `--c:${color}`, 'aria-hidden': 'true' });

  /** 参加者の一覧の「状態」の欄（14.3の表）。 */
  function memberState(m, c) {
    const isMe = m.seat === c.me;
    if (arenaRunning(c.phase)) {
      if (m.role === 'player') return { text: 'プレイ中' };
      return { text: isMe && c.round.scores_hidden ? 'いまのラウンドが終わるのを待っています' : '見学' };
    }
    if (!m.link) return { text: 'BMZとつながっていません' };
    if (c.phase === 'idle') return { text: '' };
    if (m.role === 'spectator') return { text: '見学' };
    if (m.have === false) {
      return { text: isMe ? 'この譜面がBMZのライブラリにありません（このラウンドは見学）' : 'この譜面を持っていません（このラウンドは見学）' };
    }
    if (c.phase === 'confirm') {
      if (m.ready) return { text: '準備OK', ok: true };
      if (isMe) return { text: '「準備OK」を押してください' };
      return { text: '準備を待っています' };
    }
    return { text: '譜面を確かめています' };
  }

  /* ---- 部屋 ---- */
  let arInvite = '';
  const arCode = $('ar-code');
  const arSel = { arrange: $('ar-arrange'), pick: $('ar-pick'), rounds: $('ar-rounds') };
  const reportARoom = createReport($('report-aroom'), (o) => conn?.send(o), 'ra');

  function renderARoom(s) {
    const room = s.room, info = room.arena, round = room.round || {};
    const phase = round.phase || 'idle';
    const members = room.members || [], players = round.players || [];
    const me = members.find((m) => m.seat === info.me) || null;
    const isHost = info.host === info.me, isPicker = room.picker === info.me;
    const waitingLate = !!round.scores_hidden;

    // 部屋コードと人数
    const invite = typeof room.invite === 'string' && room.invite ? room.invite : '';
    arInvite = invite;
    setText(arCode, room.code);
    $('ar-copy').hidden = !invite;
    $('ar-invite').hidden = !(invite && invite !== room.code);
    if (invite && invite !== room.code) setText($('ar-invite-str'), invite);
    if (invite && createdHere && isHost) {
      createdHere = false;
      copiedRoom = '';
      const code = room.code;
      try {
        navigator.clipboard?.writeText(invite).then(() => { copiedRoom = code; if (state) render(); }, () => {});
      } catch { /* 何も出さない */ }
    }
    setText($('ar-meta'), `${info.capacity}人部屋　いま${members.length}人` + (invite && copiedRoom === room.code ? '　コードはコピー済みです' : ''));
    reportARoom.update(s);

    // 参加者の一覧（自分が先頭。色は並びの順）
    const lay = arenaLayout(members.map((m) => m.seat), info.me);
    const ctx = { me: info.me, phase, round, players };
    const rows = [...members]
      .sort((a, b) => lay.get(a.seat).pos - lay.get(b.seat).pos)
      .map((m) => ({ name: m.name || '', color: lay.get(m.seat).color, me: m.seat === info.me, host: m.seat === info.host, pick: m.seat === room.picker, state: memberState(m, ctx), firsts: m.firsts ?? 0 }));
    const empty = Math.max(0, (info.capacity || 0) - members.length);
    const sig = JSON.stringify([rows, empty]);
    const ul = $('ar-members');
    if (sigs.get(ul) !== sig) {
      sigs.set(ul, sig);
      ul.replaceChildren(
        ...rows.map((r) => h('li', { class: 'a-mem' },
          swatch(r.color),
          h('span', { class: 'a-name' },
            h('span', { class: 'a-nm', text: r.name, title: r.name }),
            r.me ? h('span', { class: 'a-tag', text: 'あなた' }) : null,
            r.host ? h('span', { class: 'a-tag', text: 'ホスト' }) : null,
            r.pick ? h('span', { class: 'a-tag', text: '選曲' }) : null),
          h('span', { class: 'a-state' + (r.state.ok ? ' ok' : ''), text: r.state.text }),
          h('span', { class: 'a-firsts', text: `1位 ${r.firsts}回` }))),
        ...Array.from({ length: empty }, () => h('li', { class: 'a-mem empty' },
          h('span', { class: 'a-sw' }), h('span', { class: 'a-name', text: '空いています' }), h('span'), h('span'))));
    }
    const alone = members.length < 2;
    $('ar-wait').hidden = !alone;
    if (alone) {
      setText($('ar-wait'), 'ほかの人が入るのを待っています。'
        + (invite && invite !== room.code ? '招待コードを送ってください。' : `コード ${room.code} を伝えてください。`)
        + (room.invite_scope === 'lan' ? MSG.lanNote : ''));
    }

    // ラウンド
    const pickerM = members.find((m) => m.seat === room.picker);
    const pickerName = room.picker === info.me ? 'あなた' : (pickerM?.name || `席${room.picker}`);
    setText($('ar-round'), `第${round.number ?? 1}ラウンド　選曲: ${pickerName}`);
    let chart = null, note = '', msg = '';
    if (waitingLate) {
      msg = 'いまのラウンドが終わるのを待っています。';
    } else if (phase === 'idle') {
      chart = room.candidate;
      note = chart ? (isPicker ? 'BMZで選んでいる譜面です。' : `${pickerName}が選んでいる譜面です。`) : '';
      if (!chart) msg = isPicker ? 'BMZの選曲画面で、対戦したい曲を選んでください。' : `${pickerName}が曲を選んでいます。`;
    } else {
      chart = round.chart;
      note = isPicker ? 'この曲で対戦します。' : `${pickerName}がこの曲を提案しています。`;
    }
    setText($('ar-note'), note);
    renderChart($('ar-chart'), chart, 'arena');
    $('ar-chart').hidden = !chart;
    setText($('ar-msg'), msg);
    const se = round.start_error;
    $('ar-start-msg').hidden = !se;
    setText($('ar-start-msg'), se ? (MSG.startErr[se] || 'BMZで譜面を開始できませんでした。') : '');

    // 操作
    const bPro = $('ar-propose'), bCan = $('ar-cancel'), bRdy = $('ar-ready'), bNow = $('ar-startnow');
    bPro.hidden = !(phase === 'idle' && isPicker);
    bPro.disabled = !(room.candidate && me?.link);
    bCan.hidden = !((phase === 'proposed' || phase === 'confirm') && (isPicker || isHost));
    bRdy.hidden = !(phase === 'confirm' && me?.have === true && me.role !== 'spectator');
    if (!bRdy.hidden) {
      setText(bRdy, me.ready ? '準備を取り消す' : '準備OK');
      bRdy.classList.toggle('primary', !me.ready);
    }
    const arBlocked = typeof room.ready_blocked === 'string' && room.ready_blocked !== '';
    bRdy.disabled = arBlocked;
    $('ar-blocked').hidden = !arBlocked;
    if (arBlocked) setText($('ar-blocked'), blockedMsg(room.ready_blocked) + ' このラウンドは見学になります。');
    bNow.hidden = !(phase === 'confirm' && isHost);
    bNow.disabled = !round.can_start_now;
    setText(bNow, `いまの人数で始める（${round.ready_count ?? 0}人）`);
    $('ar-auto').hidden = phase !== 'confirm';

    // 設定（ホストだけ変更できる）
    const st = room.settings || {};
    ensureOption(arSel.rounds, String(st.rounds ?? 3), String(st.rounds ?? 3));
    aSync(arSel.arrange, st.arrange ?? '');
    const arS = sRandomRoomNote(room, st.arrange);
    $('ar-arrange-note').hidden = !arS;
    if (arS) setText($('ar-arrange-note'), arS);
    aSync(arSel.pick, st.pick === 'host' ? 'host' : 'rotate');
    aSync(arSel.rounds, String(st.rounds ?? 3));
    for (const sel of Object.values(arSel)) sel.disabled = !isHost;
    $('ar-settings-note').hidden = isHost;
    if (document.activeElement !== $('ar-autoflow')) $('ar-autoflow').checked = s.config?.auto_flow !== false;

    // これまでのラウンド（番号、曲、1位の人とEX、自分の順位）
    const hist = room.history || [];
    const hsig = JSON.stringify([hist, info.me]);
    const hbody = $('ar-history-body');
    if (sigs.get(hbody) !== hsig) {
      sigs.set(hbody, hsig);
      hbody.replaceChildren(...hist.map((e) => {
        const ps = e.players || [];
        const top = ps.filter((p) => p.rank === 1);
        const mine = ps.find((p) => p.seat === info.me);
        return h('tr', null,
          h('td', { class: 'dim', text: e.number }),
          h('td', { class: 'ellip', text: e.chart?.title || '', title: e.chart?.title || '' }),
          h('td', { class: 'ellip', text: top.length ? `${top.map((p) => p.name).join('、')}　${top[0].ex}` : '—' }),
          h('td', { class: 'num', text: mine ? `${mine.rank}位` : '見学' }));
      }));
    }
    $('ar-history').hidden = hist.length === 0;
  }

  const arPush = () => send({
    type: 'set_settings',
    arrange: arSel.arrange.value || null,
    pick: arSel.pick.value,
    rounds: parseInt(arSel.rounds.value, 10) || 0,
  });
  for (const sel of Object.values(arSel)) sel.addEventListener('change', arPush);
  $('ar-autoflow').addEventListener('change', () => send({ type: 'set_config', auto_flow: $('ar-autoflow').checked }));
  $('ar-propose').addEventListener('click', () => send({ type: 'propose', ready: true }));
  $('ar-cancel').addEventListener('click', () => send({ type: 'cancel' }));
  $('ar-ready').addEventListener('click', () => {
    const m = state?.room?.members?.find((x) => x.seat === state.room.arena?.me);
    send({ type: 'ready', ready: !m?.ready });
  });
  $('ar-startnow').addEventListener('click', () => send({ type: 'start_now' }));
  $('ar-leave').addEventListener('click', () => send({ type: 'leave_room' }));
  $('ar-copy').addEventListener('click', (e) => {
    const bare = !$('ar-invite').hidden;
    copyInvite(e.currentTarget, bare ? $('ar-invite-str') : arCode, arInvite);
  });
  $('aq-next').addEventListener('click', () => send({ type: 'next_round' }));
  $('aq-leave').addEventListener('click', () => send({ type: 'leave_room' }));

  /* ---- 対戦中 ---- */
  const apCols = $('ap-cols'), apNames = $('ap-names');
  let apSig = '';
  let apItems = [];

  /** 棒グラフ。人数や名前が変わったときだけ作り直し、値は同じ要素に入れ直す（棒の動きがつながる）。 */
  function updateGraph(ordered, lay, maxEx) {
    const sig = JSON.stringify(ordered.map((p) => [p.seat, (p.name || `席${p.seat}`), lay.get(p.seat).color]));
    if (sig !== apSig) {
      apSig = sig;
      apItems = ordered.map((p) => {
        const color = lay.get(p.seat).color;
        const name = (p.name || `席${p.seat}`);
        const bar = h('div', { class: 'a-bar' });
        const tip = h('div', { class: 'a-tip' });
        const ex = h('span', { class: 'a-ex' });
        return {
          bar, tip, ex,
          col: h('div', { class: 'a-col', style: `--c:${color}` }, bar, tip),
          cell: h('div', { class: 'a-cell', style: `--c:${color}` }, ex, h('span', { class: 'a-nm', text: name, title: name })),
        };
      });
      apCols.replaceChildren(...apItems.map((i) => i.col));
      apNames.replaceChildren(...apItems.map((i) => i.cell));
    }
    ordered.forEach((p, i) => {
      const it = apItems[i];
      const f = maxEx > 0 ? Math.min(1, p.ex_at_my_note / maxEx) : 0;
      const pct = (f * 100).toFixed(2) + '%';
      it.bar.style.height = pct;
      it.tip.style.bottom = pct;
      setText(it.tip, ordinal(p.rank));
      setText(it.ex, pad4(p.ex_at_my_note));
      it.col.classList.toggle('gone', !!p.left);
      it.cell.classList.toggle('gone', !!p.left);
    });
  }

  const apDiff = $('ap-diff');
  let apCount = null;
  function renderAPlay(s) {
    const room = s.room, info = room.arena, round = room.round || {};
    const players = round.players || [], members = room.members || [];
    const lay = arenaLayout(players.map((p) => p.seat), info.me);
    const ordered = [...players].sort((a, b) => lay.get(a.seat).pos - lay.get(b.seat).pos);
    const myP = players.find((p) => p.seat === info.me);
    const maxEx = Math.max(0, ...players.map((p) => p.max_ex || 0));

    setText($('ap-title'), round.chart?.title || '');
    $('ap-title').title = round.chart?.title || '';
    const layout = round.same_layout === true ? '同じ配置' : round.same_layout === false ? '配置が違う人がいます' : '';
    const sub = $('ap-sub');
    const subSig = JSON.stringify([round.number, layout, players.length]);
    if (sigs.get(sub) !== subSig) {
      sigs.set(sub, subSig);
      sub.replaceChildren(...[`第${round.number ?? 1}ラウンド　`,
        layout ? h('span', { class: round.same_layout === false ? 'differs' : null, text: layout }) : null,
        layout ? '　' : null, `${players.length}人`].filter((x) => x !== null));
    }

    // スコア差（数え終わるまでは、数え下げの数字）
    const cd = round.phase === 'countdown' && (round.countdown_ms ?? 0) > 0 ? Math.max(1, Math.ceil(round.countdown_ms / 1000)) : null;
    const cap = $('ap-cap');
    if (cd !== null) {
      if (apCount !== cd) {
        apCount = cd;
        apDiff.className = 'a-diff-v count';
        apDiff.textContent = String(cd);
        if (!reduceMotion.matches) { apDiff.classList.remove('flip'); void apDiff.offsetWidth; apDiff.classList.add('flip'); }
      }
      setText(cap, '');
    } else {
      apCount = null;
      if (myP && typeof round.diff === 'number') {
        apDiff.className = 'a-diff-v' + (round.diff < 0 ? ' neg' : '');
        setText(apDiff, fmtDiffPad(round.diff));
        const rival = players.find((p) => p.seat === round.rival);
        setText(cap, rival ? `${rival.rank}位 ${(rival.name || `席${rival.seat}`)} との差　あなたは ${myP.rank}位` : `あなたは ${myP.rank}位`);
      } else if (myP) {
        apDiff.className = 'a-diff-v';
        setText(apDiff, fmtDiffPad(0));
        setText(cap, '');
      } else {
        apDiff.className = 'a-diff-v spec';
        setText(apDiff, 'このラウンドは見学です');
        setText(cap, '');
      }
    }

    updateGraph(ordered, lay, maxEx);

    // 順位の表（順位の高い順。毎回並べ替える）
    const ranked = [...players].sort((a, b) => a.rank - b.rank || lay.get(a.seat).pos - lay.get(b.seat).pos);
    const rows = ranked.map((p) => ({ rank: p.rank, name: (p.name || `席${p.seat}`), color: lay.get(p.seat).color, me: p.seat === info.me, left: !!p.left, arr: arrangeLabel(p.arrange, p.mirror), ex: p.ex_at_my_note, rate: fmtRate(p.ex_at_my_note, p.max_ex) }));
    const tb = $('ap-table-body');
    const tsig = JSON.stringify(rows);
    if (sigs.get(tb) !== tsig) {
      sigs.set(tb, tsig);
      tb.replaceChildren(...rows.map((r) => h('tr', { class: (r.me ? 'me' : '') + (r.left ? ' gone' : '') },
        h('td', { text: `${r.rank}位` }),
        h('td', { class: 'ellip', style: `color:${r.color}`, title: r.name, text: r.name }),
        h('td', { class: 'arr', title: r.arr, text: r.arr }),
        h('td', { class: 'num', text: r.ex }),
        h('td', { class: 'num', text: r.rate }))));
    }
    const spect = members.filter((m) => m.role === 'spectator').map((m) => m.name);
    setText($('ap-spect'), `見学: ${spect.length ? spect.join('、') : 'なし'}`);
    showApLag(round.phase === 'playing' ? round.judge_lag_ms : null);

    // 開始を待っているあいだ: 参加者ごとの読み込み
    const held = members.some((m) => m.role === 'player' && typeof m.start_ready === 'boolean');
    const started = players.some((p) => p.playing || p.final);
    const waiting = held && !started && cd === null;
    $('ap-wait').hidden = !waiting;
    if (waiting) {
      const playersM = members.filter((m) => m.role === 'player' && lay.has(m.seat)).sort((a, b) => lay.get(a.seat).pos - lay.get(b.seat).pos);
      setText($('ap-wait-head'), playersM.every((m) => m.start_ready) ? 'まもなく始まります' : '読み込みを待っています');
      const wsig = JSON.stringify(playersM.map((m) => [m.seat, m.name, m.start_ready]));
      const wl = $('ap-wait-list');
      if (sigs.get(wl) !== wsig) {
        sigs.set(wl, wsig);
        wl.replaceChildren(...playersM.map((m) => h('li', { class: m.start_ready ? 'done' : 'current' },
          h('span', { class: 'step-mark', 'aria-hidden': 'true' }),
          h('span', { class: 'step-text' },
            h('span', { class: 'sw-name', text: m.name, title: m.name }),
            h('span', { class: 'sw-state', text: m.start_ready ? '準備できました' : '読み込み中' })))));
      }
    }
    let msg = '';
    if (waiting || !myP) msg = '';
    else if (round.phase === 'countdown') msg = 'まもなく始まります。BMZが自動で譜面を開きます。';
    else if (!myP.playing && !myP.final) {
      msg = round.manual_start ? `${appLabel(s.player_app) || 'プレイヤー'}で、この曲を始めてください。` : 'BMZで譜面が始まるのを待っています。';
    } else if (myP.final && players.some((p) => !p.final)) msg = 'ほかの人の結果を待っています。';
    setText($('ap-msg'), msg);
  }

  /* ---- 結果 ---- */
  function renderAResult(s) {
    const room = s.room, info = room.arena, round = room.round || {};
    const players = round.players || [], members = room.members || [];
    const lay = arenaLayout(players.map((p) => p.seat), info.me);
    const myP = players.find((p) => p.seat === info.me);
    setText($('aq-title'), round.chart?.title || '');
    $('aq-title').title = round.chart?.title || '';
    setText($('aq-sub'), `第${round.number ?? 1}ラウンドの結果`);

    const big = $('aq-rank');
    if (myP) {
      big.className = 'a-bigrank';
      setText(big, `${myP.rank}位`);
      const rival = players.find((p) => p.seat === round.rival);
      setText($('aq-cap'), `${players.length}人中` + (rival && typeof round.diff === 'number' ? `　${rival.rank}位との差 ${fmtDiffPad(round.diff)}` : ''));
    } else {
      big.className = 'a-bigrank spec';
      setText(big, 'このラウンドは見学でした');
      setText($('aq-cap'), `${players.length}人が対戦しました`);
    }

    // 最後のラウンドのあと: 優勝
    const champs = Array.isArray(room.champions) ? room.champions : null;
    const ch = $('aq-champ');
    ch.hidden = !champs || champs.length === 0;
    if (!ch.hidden) {
      const best = Math.max(0, ...members.filter((m) => champs.includes(m.name)).map((m) => m.firsts ?? 0));
      setText(ch, `優勝: ${champs.join('、')}（1位 ${best}回）`);
    }

    // 順位の高い順。結果がまだ届かない人は「プレイ中」。
    const ranked = [...players].sort((a, b) => a.rank - b.rank || lay.get(a.seat).pos - lay.get(b.seat).pos);
    const rows = ranked.map((p) => ({
      rank: p.rank, name: (p.name || `席${p.seat}`), color: lay.get(p.seat).color, me: p.seat === info.me,
      arr: arrangeLabel(p.arrange, p.mirror),
      ex: p.ex, rate: fmtRate(p.ex, p.max_ex), clear: p.clear,
      firsts: members.find((m) => m.seat === p.seat)?.firsts ?? null,
    }));
    const tb = $('aq-table-body');
    const sig = JSON.stringify(rows);
    if (sigs.get(tb) !== sig) {
      sigs.set(tb, sig);
      tb.replaceChildren(...rows.map((r) => {
        const [text, color] = r.clear ? clearLamp(r.clear) : ['', ''];
        return h('tr', { class: r.me ? 'me' : '' },
          h('td', { text: `${r.rank}位` }),
          h('td', { class: 'ellip', style: `color:${r.color}`, title: r.name, text: r.name }),
          h('td', { class: 'arr', title: r.arr, text: r.arr }),
          h('td', { class: 'num', text: r.ex }),
          h('td', { class: 'num', text: r.rate }),
          h('td', null, r.clear
            ? h('span', { class: 'lamp', style: `color:${color}`, text })
            : h('span', { class: 'dim', text: 'プレイ中' })),
          h('td', { class: 'num', text: r.firsts === null ? '—' : `${r.firsts}回` }));
      }));
    }
    // 見学の人は自動では進まない（13.6.1）
    $('aq-auto').hidden = !(myP && s.config?.auto_flow !== false);
  }

  conn = connect({
    onState(s) {
      state = s;
      prog.at = performance.now();
      prog.remaining = typeof s.relay_progress?.remaining_ms === 'number' ? s.relay_progress.remaining_ms : null;
      retry.ms = typeof s.tunnel_retry_after_ms === 'number' ? s.tunnel_retry_after_ms : null;
      retry.at = prog.at;
      render();
    },
    onStream(m) {
      const body = (k) => m[k] && typeof m[k] === 'object' && !Array.isArray(m[k]) ? m[k] : m;
      if (m.type === 'opp_play_start') pf.start(body('play_start'));
      else if (m.type === 'opp_judges') pf.judges(m.events);
      else if (m.type === 'opp_tick') pf.tick(body('tick'));
      else if (m.type === 'report_preview' && typeof m.json === 'string') {
        reportEntry.setPreview(m.json);
        reportRoom.setPreview(m.json);
        reportARoom.setPreview(m.json);
      }
    },
    onStatus(up) {
      linkUp = up;
      clearTimeout(lostTimer);
      if (up) { lost = false; render(); }
      else lostTimer = setTimeout(() => { lost = true; render(); }, 400);
    },
  });

  render();
}

/* ============================================================
 * デモ（?demo=名前）。WebSocketは開かず、同じ経路へ固定データを流す。
 * ============================================================ */

const sha = (c) => c.repeat(64);
const CHART_A = { sha256: sha('a'), md5: '', title: '星降る路地裏のタンゴ', subtitle: '[SP ANOTHER]', artist: 'Mizuhiki feat. 紬', key_mode: '7k', level: 12 };
const CHART_B = { sha256: sha('b'), md5: '', title: 'Chromatic Lullaby', subtitle: '', artist: 'dotsea', key_mode: '7k', level: 10 };
// 副題・レベルが空の譜面（confirm デモで使う）
const CHART_NOMETA = { ...CHART_B, subtitle: '', level: null };
const CHART_C = {
  sha256: sha('c'), md5: '',
  title: '遥かなる銀河鉄道の夜に響く無数の鐘と記憶のための組曲 第二楽章 終末の鐘は二度鳴る',
  subtitle: '-Another Revival-', artist: '夜ノ森 六花 vs. Catnap Orchestra', key_mode: '7k', level: 13,
};

const RL_DEMO_MS = 9 * 60 * 1000;
const INVITE_TUNNEL = 'wss://quiet-river-tablet.trycloudflare.com/room#K7M2QX';
const INVITE_LAN = 'ws://192.168.1.23:39080/room#K7M2QX';

const zeroP = (o = {}) => ({ playing: false, ex: 0, max_ex: 0, past_notes: 0, total_notes: 0, combo: 0, max_combo: 0, bp: 0, gauge: 0, counts: [0, 0, 0, 0, 0, 0], final: false, arrange: null, mirror: false, ...o });

function demoRoom(over = {}, roundOver = {}) {
  return {
    code: 'K7M2QX', role: 'host',
    invite: INVITE_TUNNEL, invite_scope: 'tunnel',
    me: { name: 'tam' }, peer: { name: 'しろねこ' },
    settings: { arrange: null, pick: 'alternate', rounds: 5 },
    wins: { me: 1, peer: 1, draws: 0 },
    picker: 'me', candidate: null,
    round: {
      number: 3, phase: 'idle', chart: null,
      have: { me: null, peer: null }, ready: { me: false, peer: false },
      countdown_ms: 0, same_layout: null,
      me: zeroP(), peer: zeroP(), diff_at_same_note: 0, winner: null,
      ...roundOver,
    },
    history: [
      { number: 1, chart: CHART_B, me_ex: 1820, peer_ex: 1764, max_ex: 2400, winner: 'me' },
      { number: 2, chart: CHART_C, me_ex: 2011, peer_ex: 2040, max_ex: 2400, winner: 'peer' },
    ],
    ...over,
  };
}
function demoState(room, over = {}) {
  return {
    version: '0.1.0', link: 'connected', bmz_scene: 'select', relay: 'connected', relay_error: null,
    tunnel_available: true, prewarm: { state: 'off', progress: null },
    config: { name: 'tam', relay_url: '', public_url: '', tunnel: 'auto', prewarm: true, note_speed: 1.0, public_relay: true },
    public_relay: { state: 'off', notice: '', update: null },
    reports: { available: false, consent: 'ask', manual: null },
    room, ...over,
  };
}

const RESULT_ME = zeroP({ ex: 1057, max_ex: 1224, past_notes: 612, total_notes: 612, combo: 120, max_combo: 301, bp: 6, counts: [468, 121, 17, 2, 4, 0], final: true, arrange: 'random', mirror: false });
const RESULT_PEER = zeroP({ ex: 1020, max_ex: 1224, past_notes: 612, total_notes: 612, combo: 33, max_combo: 187, bp: 13, counts: [441, 138, 21, 5, 7, 1], final: true, arrange: 'random', mirror: true });

function demoScenario(name) {
  const st = (room, over) => demoState(room, over);
  switch (name) {
    case 'entry':
      return st(null, { link: 'disconnected', bmz_scene: 'other', prewarm: { state: 'ready', progress: null }, config: { name: '', relay_url: '', public_url: '', tunnel: 'auto', prewarm: true, note_speed: 1.0 } });
    case 'prewarming':
      return st(null, { prewarm: { state: 'preparing', progress: null } });
    case 'consent':   // 許可の確認（公開サーバーのビルド）
      return st(null, { public_relay: { state: 'ok', notice: '', update: null }, reports: { available: true, consent: 'ask', manual: null } });
    case 'publicok':   // 新しい版とお知らせ
      return st(null, {
        public_relay: { state: 'ok', notice: '7月1日の夜は、サーバーの点検で数分止まります。', update: { latest_build: 2, download_url: 'https://example.com/bms-battle/latest' } },
        reports: { available: true, consent: 'on', manual: null },
      });
    case 'publictoold':
      return st(null, { public_relay: { state: 'too_old', notice: '', update: { latest_build: 3, download_url: 'https://example.com/bms-battle/latest' } }, reports: { available: true, consent: 'on', manual: null } });
    case 'publicroom':   // 公開サーバーの部屋（6文字だけを大きく）
      return st(demoRoom({ peer: null, history: [], wins: { me: 0, peer: 0, draws: 0 }, invite: 'K7M2QX', invite_scope: 'public_relay' }, { number: 1 }),
        { public_relay: { state: 'ok', notice: '', update: null }, reports: { available: true, consent: 'on', manual: null } });
    case 'fallback':   // 公開サーバーにつながらず、別の方法を用意している
      return st(null, {
        relay: 'preparing', public_relay: { state: 'unreachable', notice: '', update: null },
        reports: { available: true, consent: 'on', manual: null },
        relay_progress: { steps: ['relay', 'tunnel', 'settle', 'probe'], current: 'tunnel', elapsed_ms: 2000, remaining_ms: 8000, attempt: null },
      });
    case 'ratelimited':
      return st(null, { prewarm: { state: 'failed', reason: 'tunnel_rate_limited', progress: null }, tunnel_retry_after_ms: RL_DEMO_MS });
    case 'prewarmfail':
      return st(null, { prewarm: { state: 'failed', progress: null } });
    case 'preparing':
      return st(null, { relay: 'preparing' });
    case 'preparingroom':   // 部屋が先にできていて、招待コードがまだ無い場合
      return st(demoRoom({ peer: null, history: [], wins: { me: 0, peer: 0, draws: 0 }, invite: null, invite_scope: null }, { number: 1 }),
        { relay: 'preparing', relay_progress: { steps: ['relay', 'tunnel', 'settle', 'probe'], current: 'settle', elapsed_ms: 5200, remaining_ms: 4800, attempt: null } });
    case 'joining':
      return st(null, { relay: 'connecting' });
    case 'tunnelfail':
      return st(null, { relay: 'error', relay_error: 'tunnel_failed' });
    case 'lan':
      return st(demoRoom({ peer: null, history: [], wins: { me: 0, peer: 0, draws: 0 }, invite: INVITE_LAN, invite_scope: 'lan' }, { number: 1 }));
    case 'waiting':
      return st(demoRoom({ peer: null, history: [], wins: { me: 0, peer: 0, draws: 0 } }, { number: 1 }));
    case 'room':
      return st(demoRoom({ candidate: CHART_A }));
    case 'missing':
      return st(demoRoom({ candidate: CHART_C }, { phase: 'proposed', chart: CHART_C, have: { me: true, peer: false } }));
    case 'confirm':
      return st(demoRoom({ candidate: CHART_NOMETA }, { phase: 'confirm', chart: CHART_NOMETA, have: { me: true, peer: true }, ready: { me: false, peer: true } }));
    case 'countdown':
      return st(demoRoom({ candidate: CHART_A }, {
        phase: 'countdown', chart: CHART_A, have: { me: true, peer: true }, ready: { me: true, peer: true },
        countdown_ms: 3000, me: zeroP({ total_notes: 612, max_ex: 1224 }), peer: zeroP({ total_notes: 612, max_ex: 1224 }),
      }));
    case 'result':
      return st(demoRoom({ candidate: null, wins: { me: 2, peer: 1, draws: 0 } }, {
        phase: 'finished', chart: CHART_A, have: { me: true, peer: true }, ready: { me: true, peer: true },
        same_layout: true, me: RESULT_ME, peer: RESULT_PEER, diff_at_same_note: 37, winner: 'me',
      }));
    case 'match':
      return st(demoRoom({
        wins: { me: 2, peer: 1, draws: 0 }, settings: { arrange: 'random', pick: 'alternate', rounds: 3 },
        history: [
          { number: 1, chart: CHART_B, me_ex: 1820, peer_ex: 1764, max_ex: 2400, winner: 'me' },
          { number: 2, chart: CHART_C, me_ex: 2011, peer_ex: 2040, max_ex: 2400, winner: 'peer' },
          { number: 3, chart: CHART_A, me_ex: 1057, peer_ex: 1020, max_ex: 1224, winner: 'me' },
        ],
      }, {
        phase: 'finished', chart: CHART_A, same_layout: true, me: RESULT_ME, peer: RESULT_PEER, diff_at_same_note: 37, winner: 'me',
      }));
    default:
      return null;
  }
}

/* ---- アリーナのデモ（?demo=arena-room など。?n=人数 ?p=曲の進み 0〜1 ?spec=1 見学の人の画面） ---- */
const ARENA_NAMES = ['tam', 'しろねこ', 'MIKAN', 'tester_with_long_name_xyz', 'ぽん', 'Kuro', 'ゆきだるま', 'R'];
const ARENA_RATE = [0.91, 0.935, 0.88, 0.962, 0.79, 0.905, 0.86, 0.94];
const ARENA_CLEAR = ['hard', 'hard', 'normal', 'ex_hard', 'failed', 'normal', 'easy', 'full_combo'];

/** 席ごとの成績。順位は、サーバーと同じ決まり（大きい順、同点は同じ順位で次を飛ばす）で作る。 */
function arenaPlayers(n, p, opts = {}) {
  const total = 1533, maxEx = total * 2;
  const list = Array.from({ length: n }, (_, i) => {
    const wob = Math.sin(p * 9 + i * 1.7) * 0.012 + Math.sin(p * 23 + i) * 0.006;
    const ex = Math.round(maxEx * p * Math.max(0, Math.min(1, ARENA_RATE[i] + wob * (1 - p * 0.5))));
    const done = p >= 1;
    return {
      seat: i + 1, name: ARENA_NAMES[i], playing: !done, ex, ex_at_my_note: ex, max_ex: maxEx, past_notes: Math.round(total * p), total_notes: total,
      max_combo: 0, bp: 0, gauge: 0.8, clear: done && !(opts.pending || []).includes(i + 1) ? ARENA_CLEAR[i] : null,
      final: done && !(opts.pending || []).includes(i + 1), left: (opts.left || []).includes(i + 1), rank: 1,
      arrange: ['random', 'random', 'off', 's-random', 'mirror', 's-random', 'mirror', 'random'][i], mirror: i === 1,
    };
  });
  const sorted = [...list].sort((a, b) => b.ex_at_my_note - a.ex_at_my_note || a.seat - b.seat);
  sorted.forEach((q, k) => { q.rank = k > 0 && sorted[k - 1].ex_at_my_note === q.ex_at_my_note ? sorted[k - 1].rank : k + 1; });
  return list;
}

function demoArenaRoom(o = {}) {
  const n = o.n ?? 4;                       // 部屋にいる人数
  const cap = o.cap ?? Math.max(n, 4);
  const me = o.me ?? 1;
  const phase = o.phase ?? 'idle';
  const members = Array.from({ length: n }, (_, i) => ({
    seat: i + 1, name: ARENA_NAMES[i], firsts: [1, 0, 1, 0, 0, 0, 0, 0][i], link: true,
    have: o.have ? o.have[i] ?? null : null, ready: !!(o.ready || []).includes(i + 1), start_ready: null, role: null,
    ...(o.member ? o.member(i + 1) : {}),
  }));
  const players = o.players ?? [];
  const mine = players.find((q) => q.seat === me);
  let rival = null, diff = null;
  if (phase !== 'idle' && mine) {
    const best = [...players].sort((a, b) => a.rank - b.rank || a.seat - b.seat);
    const others = best.filter((q) => q.seat !== me);
    const r = mine.rank === 1 ? others[0] : best[0];
    if (r) { rival = r.seat; diff = mine.ex_at_my_note - r.ex_at_my_note; }
  }
  return {
    code: 'K7M2QX', invite: o.invite ?? 'K7M2QX', invite_scope: o.scope ?? 'public_relay',
    arena: { capacity: cap, me, host: o.host ?? 1 },
    members,
    settings: { arrange: null, pick: 'rotate', rounds: 3 },
    picker: o.picker ?? 2,
    candidate: o.candidate ?? null,
    round: {
      number: o.number ?? 2, phase, chart: o.chart ?? null, countdown_ms: o.countdown ?? 0,
      start_error: null, same_layout: o.same ?? null, can_start_now: !!o.canStart, ready_count: (o.ready || []).length,
      manual_start: false, players, scores_hidden: !!o.hidden, rival, diff,
    },
    history: o.history === false ? [] : [
      { number: 1, chart: CHART_B, max_ex: 3066, players: [
        { seat: 1, name: 'tam', ex: 2841, clear: 'hard', rank: 1 }, { seat: 2, name: 'しろねこ', ex: 2790, clear: 'hard', rank: 2 },
        { seat: 3, name: 'MIKAN', ex: 2655, clear: 'normal', rank: 3 }] },
    ],
    champions: o.champions ?? null,
  };
}

function demoArenaScenario(name, q) {
  const n = Math.max(3, Math.min(8, parseInt(q.get('n'), 10) || 4));
  const p = q.get('p') === null ? 0.62 : Math.max(0, Math.min(1, parseFloat(q.get('p')) || 0));
  const spec = q.get('spec') === '1';
  const left = q.get('left') ? q.get('left').split(',').map(Number) : [];
  const st = (room, over) => demoState(room, { arena_relay: 'yes', ...over });
  const playRoom = (phase, pp, extra = {}) => {
    const me = spec ? n + 1 : 1;
    const players = arenaPlayers(n, pp, { left, ...(extra.players || {}) });
    return demoArenaRoom({
      n: spec ? n + 1 : n, cap: Math.max(8, n + 1), me, phase, chart: CHART_A, same: true, players, ...extra,
      member: (seat) => ({ role: seat <= n ? 'player' : 'spectator', have: seat <= n, ready: true, ...(extra.memberOver ? extra.memberOver(seat) : {}) }),
    });
  };
  switch (name) {
    case 'arena-entry':
      return st(null, { config: { name: '', relay_url: '', public_url: '', tunnel: 'auto', prewarm: true, note_speed: 1.0, capacity: 4 }, public_relay: { state: 'ok', notice: '', update: null } });
    case 'arena-entry-no':
      return st(null, { arena_relay: 'no', config: { name: '', relay_url: '', public_url: '', tunnel: 'auto', prewarm: true, note_speed: 1.0, capacity: 4 } });
    case 'arena-unsupported':
      return st(null, { arena_relay: 'unknown', relay: 'error', relay_error: 'arena_unsupported', config: { name: '', relay_url: 'wss://example.net/room', public_url: '', tunnel: 'auto', prewarm: true, note_speed: 1.0, capacity: 4 } });
    case 'arena-room-idle':   // 選曲者（自分）が曲を選んでいる。1人しかいない
      return st(demoArenaRoom({ n: 1, cap: 4, picker: 1, candidate: CHART_A, history: false, number: 1 }));
    case 'arena-room-idle2':
      return st(demoArenaRoom({ n: 3, cap: 4, picker: 1, candidate: CHART_A }));
    case 'arena-room':        // 確認中。1人は譜面なし、1人は自動待ち
      return st(demoArenaRoom({
        n: 5, cap: 6, picker: 2, chart: CHART_A, phase: 'confirm', ready: [2, 5], canStart: true, have: [true, true, false, true, true],
        member: (seat) => (seat === 5 ? { link: false } : {}),
      }));
    case 'arena-room-guest':  // ホストでない人の確認中（自分は3番目で、まだ準備OKでない）
      return st(demoArenaRoom({ n: 4, cap: 4, me: 3, host: 1, picker: 2, chart: CHART_A, phase: 'confirm', ready: [1, 2], have: [true, true, true, true] }), { bmz_scene: 'other' });
    case 'arena-wait':        // 途中で入った
      return st(demoArenaRoom({
        n: 4, cap: 4, me: 4, phase: 'playing', hidden: true, member: (seat) => (seat === 4 ? { role: 'spectator' } : { role: 'player' }),
      }));
    case 'arena-countdown':
      return st(playRoom('countdown', 0, { countdown: 2400 }));
    case 'arena-loading': {
      const room = playRoom('countdown', 0, { countdown: 0, memberOver: (seat) => ({ start_ready: seat % 2 === 1 }) });
      room.round.players.forEach((x) => { x.playing = false; });
      return st(room);
    }
    case 'arena-play':
      return st(playRoom('playing', p));
    case 'arena-result':
      return st(playRoom('finished', 1, { history: false }));
    case 'arena-pending':     // 結果が届いていない人がいる
      return st(playRoom('finished', 1, { players: { pending: [2, 4] } }));
    case 'arena-champ': {
      const room = playRoom('finished', 1, { champions: ['しろねこ', 'tam'], number: 3 });
      return st(room);
    }
    default:
      return null;
  }
}

/* ---- 合成譜面（約60秒・7鍵+スクラッチ・約600ノーツ・LNあり） ---- */
function mulberry32(a) {
  return () => {
    a |= 0; a = (a + 0x6D2B79F5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function genChart() {
  const rnd = mulberry32(20240607);
  const notes = [];
  const busy = new Float64Array(8);
  let id = 0;
  for (let slot = 20; slot <= 580; slot++) {
    const tm = slot * 100000;
    const want = (rnd() < 0.8 ? 1 : 0) + (rnd() < 0.35 ? 1 : 0);
    const used = new Set();
    for (let k = 0; k < want; k++) {
      let lane = rnd() < 0.12 ? 0 : 1 + Math.floor(rnd() * 7);
      let tries = 0;
      while ((busy[lane] > tm || used.has(lane)) && tries++ < 8) lane = rnd() < 0.1 ? 0 : 1 + Math.floor(rnd() * 7);
      if (busy[lane] > tm || used.has(lane)) continue;
      used.add(lane);
      if (lane !== 0 && rnd() < 0.045) {
        const end = tm + Math.round((0.4 + rnd() * 0.9) * 10) * 100000;
        busy[lane] = end + 100000;
        notes.push([id++, tm, lane, 1, end]);
      } else {
        busy[lane] = tm + 100000;
        notes.push([id++, tm, lane, 0, 0]);
      }
    }
  }
  notes.sort((a, b) => a[1] - b[1] || a[2] - b[2]);
  return notes;
}

/** 1人ぶんの判定列を作る。 */
function simulate(notes, probs, seed) {
  const rnd = mulberry32(seed);
  const ev = [];
  for (let i = 0; i < notes.length; i++) {
    const nt = notes[i];
    let r = rnd(), code = 0;
    while (code < 4 && r >= probs[code]) { r -= probs[code]; code++; }
    // probs は PG,GR,GD,BAD の確率。残りがPOOR。
    let delta, time;
    if (code === 4) { delta = 0; time = nt[1] + 200000; }
    else {
      const span = [14000, 40000, 85000, 130000][code];
      delta = Math.round((rnd() * 2 - 1) * span);
      time = nt[1] + delta;
    }
    const side = code >= 4 || Math.abs(delta) < 12000 ? 0 : delta < 0 ? 1 : 2;
    ev.push({ time, code, side, delta, idx: i });
  }
  ev.sort((a, b) => a.time - b.time);
  const n = ev.length;
  const exAt = new Int32Array(n + 1), comboAt = new Int32Array(n + 1), maxAt = new Int32Array(n + 1), bpAt = new Int32Array(n + 1);
  for (let k = 0; k < n; k++) {
    const c = ev[k].code;
    exAt[k + 1] = exAt[k] + (c === 0 ? 2 : c === 1 ? 1 : 0);
    comboAt[k + 1] = c <= 2 ? comboAt[k] + 1 : 0;
    maxAt[k + 1] = Math.max(maxAt[k], comboAt[k + 1]);
    bpAt[k + 1] = bpAt[k] + (c >= 3 ? 1 : 0);
  }
  return { ev, exAt, comboAt, maxAt, bpAt, n };
}

function countBefore(ev, tUs) {
  let lo = 0, hi = ev.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (ev[mid].time <= tUs) lo = mid + 1; else hi = mid;
  }
  return lo;
}

function demoPlay(handlers) {
  const notes = genChart();
  const total = notes.length;
  const meS = simulate(notes, [0.80, 0.14, 0.035, 0.012], 11);
  const peS = simulate(notes, [0.76, 0.17, 0.04, 0.015], 29);
  const maxEx = total * 2;
  const LOOP_MS = 66000, END_US = 60500000;
  const startOffset = (parseFloat(new URLSearchParams(location.search).get('at')) || 0) * 1000;
  const T0 = performance.now() - startOffset;
  const lanes = 8;
  const ps = () => ({
    type: 'opp_play_start', play_id: playId, chart: CHART_A, total_notes: total,
    arrange: 'random', arrange_2p: 'off', double_option: 'off', seed: 1, armed: true,
    ln_policy: 'ln', rule_mode: 'beatoraja', gauge: 'normal', end_time_us: END_US,
    lane_count: lanes, scratch_lanes: [0], layout_hash: 'x', notes,
  });
  let playId = 1;
  let lastT = -1;
  let ptr = 0;
  let seq = 0;
  let tick = 0;
  const keyUntil = new Float64Array(8);
  let cfg = { name: 'tam', relay_url: '', public_url: '', tunnel: 'auto', prewarm: true, note_speed: 1.0 };

  function playerObj(S, tUs, final) {
    const k = final ? S.n : countBefore(S.ev, tUs);
    return { k, obj: zeroP({ playing: !final, ex: S.exAt[k], max_ex: maxEx, past_notes: k, total_notes: total, combo: S.comboAt[k], max_combo: S.maxAt[k], bp: S.bpAt[k], gauge: 0.8, final }) };
  }
  function stateAt(tUs) {
    const final = tUs >= END_US;
    const a = playerObj(meS, tUs, final), b = playerObj(peS, tUs, final);
    const kk = Math.min(a.k, peS.n);
    const diff = meS.exAt[kk] - peS.exAt[kk];
    return demoState(demoRoom({ candidate: CHART_A, wins: { me: 1, peer: 1, draws: 0 } }, {
      phase: 'playing', chart: CHART_A, have: { me: true, peer: true }, ready: { me: true, peer: true },
      same_layout: true, me: a.obj, peer: b.obj, diff_at_same_note: diff,
      start_ready: { me: true, peer: true },
      start_offset_ms: final ? null : Math.round(80 + 40 * Math.sin(tUs / 1.5e6)),
      judge_lag_ms: final ? null : { median: 80, max: 140 },
    }), { bmz_scene: 'play', config: cfg });
  }

  handlers.onStatus(true);
  handlers.onStream(ps());

  const timer = setInterval(() => {
    const el = (performance.now() - T0) % LOOP_MS;
    const tUs = Math.round(el * 1000);
    if (el < lastT) {
      playId++; ptr = 0; keyUntil.fill(0);
      handlers.onStream(ps());
    }
    lastT = el;
    // 相手の判定を、前回から今回までの分だけ流す
    const evs = [];
    while (ptr < peS.ev.length && peS.ev[ptr].time <= tUs) {
      const e = peS.ev[ptr++];
      const nt = notes[e.idx];
      evs.push([seq++, e.time, nt[2], e.code, e.side, e.delta, true, nt[0]]);
      if (e.code < 4) keyUntil[nt[2]] = nt[3] === 1 ? nt[4] : e.time + 90000;
    }
    if (evs.length) handlers.onStream({ type: 'opp_judges', play_id: playId, events: evs });
    let keys = 0;
    for (let l = 0; l < lanes; l++) if (keyUntil[l] > tUs) keys |= 1 << l;
    const k = Math.min(countBefore(peS.ev, tUs), peS.n);
    handlers.onStream({
      type: 'opp_tick', play_id: playId, time_us: tUs, ex: peS.exAt[k], combo: peS.comboAt[k],
      max_combo: peS.maxAt[k], past_notes: k, gauge: 0.8, keys,
    });
    if ((tick++ & 1) === 0) handlers.onState(stateAt(tUs));
  }, 33);
  void timer;

  return {
    send(m) {
      if (m.type === 'set_config') { cfg = { ...cfg, ...m }; delete cfg.type; }
    },
  };
}

function runDemo(name, handlers) {
  if (name === 'play') return demoPlay(handlers);
  let st = demoScenario(name) || demoArenaScenario(name, new URLSearchParams(location.search));
  if (!st) st = demoScenario('entry');
  const emit = () => handlers.onState(structuredClone(st));
  handlers.onStatus(true);
  emit();

  // 準備中・入室中の段階を、実際の目安の時間で進める。
  const PLAN_CREATE = {
    relay: 'preparing',
    stages: [{ id: 'relay', ms: 300 }, { id: 'tunnel', ms: 3500 }, { id: 'settle', ms: 6000 }, { id: 'probe', ms: 1500 }],
    remaining: { tunnel: (t) => (t < 4000 ? 4000 - t + 8000 : null), settle: (t) => 6000 - t + 2000, probe: (t) => (t < 2000 ? 2000 - t : null) },
  };
  const PLAN_JOIN = {
    relay: 'connecting',
    stages: [1, 2, 3].map((n) => ({ id: 'connect', ms: 1800, attempt: { n, max: 6 } })),
    remaining: {},
  };
  const demoT0 = performance.now();
  let prepTimer = 0;
  let warmTimer = 0;
  // asPrewarm: 起動時の先行準備として進める（relay ではなく prewarm に出す）
  function runProgress(plan, done, asPrewarm = false) {
    const timerOf = () => (asPrewarm ? warmTimer : prepTimer);
    if (asPrewarm) clearInterval(warmTimer); else clearInterval(prepTimer);
    const t0 = performance.now();
    const steps = [...new Set(plan.stages.map((x) => x.id))];
    const step = () => {
      const el = performance.now() - t0;
      let acc = 0, sg = null;
      for (const x of plan.stages) { if (el < acc + x.ms) { sg = x; break; } acc += x.ms; }
      if (!sg) {
        clearInterval(timerOf());
        if (asPrewarm) st.prewarm = { state: 'ready', progress: null };
        else { st.relay_progress = null; st.relay = 'connected'; }
        done(); emit(); return;
      }
      const t = el - acc;
      const rem = plan.remaining[sg.id];
      const p = { steps, current: sg.id, elapsed_ms: Math.round(el), remaining_ms: rem ? rem(t) : null, attempt: sg.attempt || null };
      if (asPrewarm) st.prewarm = { state: 'preparing', progress: p };
      else { st.relay = plan.relay; st.relay_error = null; st.relay_progress = p; }
      emit();
    };
    step();
    const id = setInterval(step, 1000);
    if (asPrewarm) warmTimer = id; else prepTimer = id;
  }
  const makeWaiting = () => {
    st.room = demoRoom({ peer: null, history: [], wins: { me: 0, peer: 0, draws: 0 } }, { number: 1 });
    st.room.me.name = st.config.name || 'tam';
  };
  const makeGuest = (code, invite) => {
    st.room = demoRoom({ role: 'guest', picker: 'peer', candidate: CHART_B, history: [], invite, invite_scope: invite ? 'relay' : null }, { number: 1 });
    st.room.code = code;
  };
  if (name === 'preparing') runProgress(PLAN_CREATE, makeWaiting);
  if (name === 'prewarming') runProgress(PLAN_CREATE, () => {}, true);
  if (name === 'joining') runProgress(PLAN_JOIN, () => makeGuest('K7M2QX', 'wss://quiet-river-tablet.trycloudflare.com/room#K7M2QX'));
  let cdTimer = 0;
  if (name === 'countdown') {
    // 3,2,1 → 読み込み待ち（自分は1秒後、相手は3秒後に準備完了）→ 開始 → 繰り返し
    const t0 = performance.now();
    const CYCLE = 10000;
    cdTimer = setInterval(() => {
      const t = (performance.now() - t0) % CYCLE;
      const r = st.room.round;
      if (t < 3000) {
        r.phase = 'countdown'; r.countdown_ms = 3000 - t; r.start_ready = { me: false, peer: false };
        r.me = zeroP({ total_notes: 612, max_ex: 1224 });
        r.start_offset_ms = null;
        r.judge_lag_ms = null;
      } else if (t < 7000) {
        const w = t - 3000;
        r.phase = 'countdown'; r.countdown_ms = 0; r.start_ready = { me: w >= 1000, peer: w >= 3000 };
      } else {
        r.phase = 'playing'; r.countdown_ms = 0; r.start_ready = { me: true, peer: true };
        r.me = zeroP({ playing: true, total_notes: 612, max_ex: 1224 });
        r.start_offset_ms = 80;
        r.judge_lag_ms = { median: 80, max: 140 };
      }
      emit();
    }, 50);
  }
  void cdTimer;

  return {
    send(m) {
      const room = st.room;
      switch (m.type) {
        case 'set_config':
          if (typeof m.reports === 'string' && st.reports) st.reports.consent = m.reports;
          Object.assign(st.config, m); delete st.config.type; break;
        case 'preview_report':
          handlers.onStream({ type: 'report_preview', json: JSON.stringify({ schema: 1, kind: 'manual', session: '9f2c41d07a3be865', tool: { build: 1, version: '0.5.3' }, rounds: [], log: [] }, null, 2) });
          return;
        case 'send_report': if (st.reports) { st.reports.manual = { state: 'sent', id: 'R-7K2M9QXA' }; } break;
        case 'save_report_file': if (st.reports) { st.reports.manual = { state: 'failed', file: 'D:\\bms-battle\\bms-battle-report-20261125-120000.json' }; } break;
        case 'create_room':
          if (name === 'ratelimited') {
            st.relay = 'error'; st.relay_error = 'tunnel_rate_limited';
            st.tunnel_retry_after_ms = Math.max(0, RL_DEMO_MS - (performance.now() - demoT0));
            break;
          }
          if (st.prewarm?.state === 'ready') { makeWaiting(); st.relay = 'connected'; break; }
          runProgress(PLAN_CREATE, makeWaiting);
          return;
        case 'join_room': {
          const c = String(m.code || '').trim();
          const i = c.indexOf('#');
          const bare = i < 0 ? c : c.slice(i + 1);
          const urlOk = i < 0 || /^wss?:\/\/\S+$/.test(c.slice(0, i));
          if (!urlOk || !/^[A-Za-z0-9]{6}$/.test(bare)) { st.relay = 'error'; st.relay_error = 'bad_invite'; break; }
          runProgress(PLAN_JOIN, () => makeGuest(bare.toUpperCase(), i < 0 ? null : c));
          return;
        }
        case 'leave_room': st.room = null; clearInterval(prepTimer); st.relay_progress = null; st.relay = 'idle'; st.relay_error = null; break;
        case 'propose': if (room?.candidate) { room.round.phase = 'proposed'; room.round.chart = room.candidate; room.round.have = { me: true, peer: true }; room.round.phase = 'confirm'; } break;
        case 'cancel': if (room) { room.round.phase = 'idle'; room.round.chart = null; room.round.ready = { me: false, peer: false }; } break;
        case 'ready': if (room) room.round.ready.me = !!m.ready; break;
        case 'next_round': if (room) { room.round = { ...demoRoom().round, number: room.round.number + 1 }; } break;
        case 'set_settings': if (room) room.settings = { arrange: m.arrange, pick: m.pick, rounds: m.rounds }; break;
        default: return;
      }
      emit();
    },
  };
}

if (document.body?.dataset.page === 'app') boot();

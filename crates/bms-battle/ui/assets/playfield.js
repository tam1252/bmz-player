// 相手のプレイ画面（docs/battle.md 7.3）。canvas に配置譜面を等速で流す。
// 毎フレームの確保を避けるため、ノーツは型付き配列に展開し、見える範囲は二分探索で絞る。

const FONT = 'Bahnschrift, "DIN Alternate", "Roboto Condensed", "BIZ UDPGothic", "Yu Gothic UI", "Hiragino Sans", sans-serif';
const JUDGE_NAMES = ['PGREAT', 'GREAT', 'GOOD', 'BAD', 'POOR', 'POOR'];
const JUDGE_COLORS = ['#EEF2F6', '#F2C94C', '#93A1B8', '#B4474B', '#B4474B', '#B4474B'];
const SIDE_NAMES = ['', 'FAST', 'SLOW'];

const BG = '#121923';
const LANE_SEP = '#2A3750';
const SEC_LINE = '#1B2533';
const LINE_WHITE = '#EEF2F6';
const NOTE_FILL = ['#EEF2F6', '#3D7DEB', '#E5484D'];       // 白 / 青 / スクラッチ
const KEY_OFF = ['#3B475B', '#1F3A6E', '#6B2A30'];
const MISS_FILL = '#4A586F';

const BASE_VISIBLE_US = 1100000;   // note_speed 1.0 で判定線から上端までに見える時間
const BEHIND_US = 250000;          // 判定線より下に残して描く時間
const STALE_MS = 500;              // これ以上tickが来なければ止める
const KEY_H = 48;
const PAD = 12;

export class Playfield {
  constructor(canvas) {
    this.cv = canvas;
    this.ctx = canvas.getContext('2d', { alpha: false });
    this.speed = 1;
    this.active = false;
    this.raf = 0;
    this.w = 0; this.h = 0; this.dpr = 0;
    this._frame = (now) => {
      this.raf = requestAnimationFrame(this._frame);
      this.draw(now);
    };
    this._clear();
    this.ro = new ResizeObserver(() => this._resize());
    this.ro.observe(canvas);
    this._resize();
  }

  /** 新しい譜面で最初から。opp_play_start で呼ぶ。 */
  start(ps) {
    const notes = Array.isArray(ps.notes) ? ps.notes : [];
    const n = notes.length;
    this.playId = ps.play_id;
    this.n = n;
    this.time = new Float64Array(n);
    this.end = new Float64Array(n);
    this.lane = new Uint8Array(n);
    this.kind = new Uint8Array(n);
    this.judged = new Uint8Array(n);
    this.idMap = new Map();
    let lnCount = 0;
    for (let i = 0; i < n; i++) {
      const nt = notes[i];                 // [id, time_us, lane, kind, end_time_us]
      this.idMap.set(nt[0], i);
      this.time[i] = nt[1];
      this.lane[i] = nt[2];
      this.kind[i] = nt[3];
      this.end[i] = nt[4];
      if (nt[3] === 1) lnCount++;
    }
    this.lnList = new Int32Array(lnCount);
    for (let i = 0, j = 0; i < n; i++) if (this.kind[i] === 1) this.lnList[j++] = i;

    const lc = Math.max(1, ps.lane_count | 0 || 1);
    this.laneCount = lc;
    this.laneColor = new Uint8Array(lc);
    this.laneX = new Float32Array(lc);
    this.laneW = new Float32Array(lc);
    const scratch = new Set(ps.scratch_lanes || []);
    for (let l = 0, k = 0; l < lc; l++) {
      if (scratch.has(l)) this.laneColor[l] = 2;
      else { this.laneColor[l] = (k & 1) ? 1 : 0; k++; }
    }
    this.scratchSet = scratch;
    this.haveTick = false;
    this.tickTime = 0; this.tickAt = 0; this.lastT = 0;
    this.keys = 0; this.combo = 0;
    this.lastJudge = -1; this.lastSide = 0;
    this._layout();
  }

  /** 相手の開始待ちに戻す。 */
  reset() { this._clear(); this._layout(); }

  setSpeed(v) { this.speed = Math.min(3, Math.max(0.5, +v || 1)); }

  judges(events) {
    if (!this.n || !Array.isArray(events)) return;
    for (let i = 0; i < events.length; i++) {
      const e = events[i];                 // [seq, time_us, lane, judge, side, delta_us, advances, note_id]
      const id = e[7];
      if (id !== null && id !== undefined) {
        const idx = this.idMap.get(id);
        if (idx !== undefined) this.judged[idx] = 1;
      }
      this.lastJudge = e[3];
      this.lastSide = e[4];
    }
  }

  tick(m) {
    if (!this.n) return;
    if (this.playId !== undefined && m.play_id !== undefined && m.play_id !== this.playId) return;
    this.tickTime = m.time_us;
    this.tickAt = performance.now();
    this.haveTick = true;
    this.keys = m.keys | 0;
    this.combo = m.combo | 0;
  }

  setActive(on) {
    on = !!on;
    if (on === this.active) return;
    this.active = on;
    if (on) {
      this._resize();
      if (!this.raf) this.raf = requestAnimationFrame(this._frame);
    } else if (this.raf) {
      cancelAnimationFrame(this.raf);
      this.raf = 0;
    }
  }

  destroy() { this.setActive(false); this.ro.disconnect(); }

  // ---- 内部 ----
  _clear() {
    this.n = 0;
    this.playId = undefined;
    this.time = this.end = null;
    this.lane = this.kind = this.judged = null;
    this.lnList = new Int32Array(0);
    this.idMap = null;
    this.laneCount = 0;
    this.laneColor = new Uint8Array(0);
    this.laneX = new Float32Array(0);
    this.laneW = new Float32Array(0);
    this.haveTick = false;
    this.keys = 0; this.combo = 0;
    this.lastJudge = -1; this.lastSide = 0; this.lastT = 0;
    this.tickTime = 0; this.tickAt = 0;
  }

  _resize() {
    const cv = this.cv;
    const w = cv.clientWidth, h = cv.clientHeight;
    const dpr = window.devicePixelRatio || 1;
    if (w === this.w && h === this.h && dpr === this.dpr) return;
    this.w = w; this.h = h; this.dpr = dpr;
    cv.width = Math.max(1, Math.round(w * dpr));
    cv.height = Math.max(1, Math.round(h * dpr));
    this._layout();
    if (!this.active) this.draw(performance.now());
  }

  _layout() {
    const lc = this.laneCount;
    this.judgeY = Math.max(40, this.h - KEY_H - 8);
    if (!lc) return;
    let sum = 0;
    for (let l = 0; l < lc; l++) sum += this.laneColor[l] === 2 ? 1.7 : 1;
    let unit = (this.w - PAD * 2) / sum;
    if (unit > 56) unit = 56;
    const fw = unit * sum;
    let x = (this.w - fw) / 2;
    this.fieldX = x; this.fieldW = fw;
    for (let l = 0; l < lc; l++) {
      const lw = unit * (this.laneColor[l] === 2 ? 1.7 : 1);
      this.laneX[l] = x; this.laneW[l] = lw;
      x += lw;
    }
  }

  _lowerBound(v) {
    const a = this.time;
    let lo = 0, hi = this.n;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (a[mid] < v) lo = mid + 1; else hi = mid;
    }
    return lo;
  }

  draw(now) {
    const ctx = this.ctx, w = this.w, h = this.h;
    if (!w || !h) return;
    if ((window.devicePixelRatio || 1) !== this.dpr) this._resize();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.fillStyle = BG;
    ctx.fillRect(0, 0, w, h);

    if (!this.n) {
      ctx.fillStyle = '#93A1B8';
      ctx.font = `400 16px ${FONT}`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText('相手の開始を待っています', w / 2, h / 2);
      return;
    }

    // 現在時刻（最後のtickから補間。届かなければ止める）
    let t = 0;
    if (this.haveTick) {
      let el = now - this.tickAt;
      if (el > STALE_MS) el = STALE_MS;
      if (el < 0) el = 0;
      t = this.tickTime + el * 1000;
      if (t < this.lastT && this.lastT - t < 60000) t = this.lastT;
    }
    this.lastT = t;

    const visible = BASE_VISIBLE_US / this.speed;
    const jy = this.judgeY;
    const pxPerUs = jy / visible;
    const lo = t - BEHIND_US;
    const hi = t + visible + 20000;
    const lc = this.laneCount, lx = this.laneX, lw = this.laneW, lcol = this.laneColor;
    const fx = this.fieldX, fw = this.fieldW;

    // 1秒ごとの薄い線（時間の流れが見えるように）
    ctx.fillStyle = SEC_LINE;
    for (let s = Math.ceil(lo / 1e6) * 1e6; s <= hi; s += 1e6) {
      ctx.fillRect(fx, jy - (s - t) * pxPerUs, fw, 1);
    }
    // レーンの区切り
    ctx.fillStyle = LANE_SEP;
    for (let l = 0; l <= lc; l++) {
      const x = l < lc ? lx[l] : lx[lc - 1] + lw[lc - 1];
      ctx.fillRect(Math.round(x) - 0.5, 0, 1, jy + KEY_H + 8);
    }

    // キービーム（判定線の上へ淡く、下の鍵盤は点灯）
    const keys = this.keys;
    for (let l = 0; l < lc; l++) {
      const on = l < 31 && ((keys >>> l) & 1) === 1;
      const c = lcol[l];
      if (on) {
        ctx.globalAlpha = 0.2;
        ctx.fillStyle = NOTE_FILL[c];
        ctx.fillRect(lx[l] + 1, jy - 64, lw[l] - 2, 64);
        ctx.globalAlpha = 1;
      }
      ctx.fillStyle = on ? NOTE_FILL[c] : KEY_OFF[c];
      ctx.fillRect(lx[l] + 1, jy + 6, lw[l] - 2, KEY_H);
    }

    // 単ノーツ
    const time = this.time, lane = this.lane, kind = this.kind, judged = this.judged;
    for (let i = this._lowerBound(lo); i < this.n; i++) {
      const tm = time[i];
      if (tm > hi) break;
      if (kind[i] !== 0 || judged[i] === 1) continue;
      const l = lane[i];
      if (l >= lc) continue;
      const y = jy - (tm - t) * pxPerUs;
      ctx.fillStyle = tm < t - 120000 ? MISS_FILL : NOTE_FILL[lcol[l]];
      ctx.fillRect(lx[l] + 1, y - 7, lw[l] - 2, 8);
    }

    // LN
    const lnList = this.lnList, endT = this.end;
    for (let k = 0; k < lnList.length; k++) {
      const i = lnList[k];
      const s = time[i], e = endT[i];
      if (e < lo || s > hi) continue;
      const l = lane[i];
      if (l >= lc) continue;
      const bx = lx[l] + lw[l] * 0.18, bw = lw[l] * 0.64;
      const yEnd = jy - (e - t) * pxPerUs;
      if (judged[i] === 1) {
        if (e <= t) continue;                         // 終点の時刻で消す
        const yStart = s <= t ? jy : jy - (s - t) * pxPerUs;
        ctx.globalAlpha = 0.9;
        ctx.fillStyle = NOTE_FILL[lcol[l]];
        ctx.fillRect(bx, yEnd, bw, yStart - yEnd);
        ctx.globalAlpha = 1;
        ctx.fillRect(lx[l] + 1, yEnd - 2, lw[l] - 2, 5);
      } else {
        const miss = s < t - 120000;
        const yStart = jy - (s - t) * pxPerUs;
        ctx.fillStyle = miss ? MISS_FILL : NOTE_FILL[lcol[l]];
        ctx.globalAlpha = 0.5;
        ctx.fillRect(bx, yEnd, bw, yStart - yEnd);
        ctx.globalAlpha = 1;
        ctx.fillRect(lx[l] + 1, yStart - 7, lw[l] - 2, 8);
        ctx.fillRect(lx[l] + 1, yEnd - 2, lw[l] - 2, 5);
      }
    }

    // 判定線
    ctx.fillStyle = LINE_WHITE;
    ctx.fillRect(fx, jy, fw, 2);

    // 判定名・コンボ・FAST/SLOW
    if (this.lastJudge >= 0) {
      const cx = fx + fw / 2;
      const bw = Math.min(fw, 220);
      ctx.globalAlpha = 0.72;
      ctx.fillStyle = BG;
      ctx.fillRect(cx - bw / 2, jy - 118, bw, 100);
      ctx.globalAlpha = 1;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'alphabetic';
      const j = this.lastJudge;
      ctx.font = `700 20px ${FONT}`;
      ctx.fillStyle = JUDGE_COLORS[j];
      ctx.fillText(JUDGE_NAMES[j], cx, jy - 88);
      if (this.lastSide !== 0 && j >= 1 && j <= 3) {
        ctx.font = `400 12px ${FONT}`;
        ctx.fillStyle = '#93A1B8';
        ctx.fillText(SIDE_NAMES[this.lastSide], cx, jy - 70);
      }
      if (this.combo > 0) {
        ctx.font = `700 44px ${FONT}`;
        ctx.fillStyle = '#EEF2F6';
        ctx.fillText(String(this.combo), cx, jy - 26);
      }
    }
  }
}

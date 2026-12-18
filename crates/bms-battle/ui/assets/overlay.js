// OBS用オーバーレイ。名前・勝ち数・スコアグラフとスコア差だけを出す（操作なし）。
import { connect, createBoard, createGraph } from '/assets/app.js';

const root = document.getElementById('ov');
const board = createBoard(document.getElementById('ov-board'), { roles: false });
const graphEl = document.getElementById('ov-graph');
const graph = createGraph(graphEl);

connect({
  onState(s) {
    const room = s?.room;
    root.hidden = !room || !room.peer;
    if (root.hidden) return;
    board.update(room);
    const round = room.round || {};
    const phase = round.phase || 'idle';
    const show = phase === 'countdown' || phase === 'playing' || phase === 'finished';
    graphEl.hidden = !show;
    if (show) {
      const cd = phase === 'countdown' ? Math.max(1, Math.ceil((round.countdown_ms ?? 0) / 1000)) : null;
      graph.update(round, cd);
    }
  },
  onStream() { /* 相手のプレイ画面は出さない */ },
  onStatus(up) { if (!up) root.hidden = true; },
});

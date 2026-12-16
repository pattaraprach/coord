import { stages } from './staff-projection.mjs'

const css = `
*{box-sizing:border-box}
body{background:#f4f5ef;color:#183932;font:16px/1.5 system-ui;margin:0 auto;padding:3vw;max-width:1480px}
h1,h2,h3,p{margin:0 0 .5rem}
h1{font:clamp(2rem,5vw,4rem) Georgia}
h2{font-size:1.12rem}h3{font-size:1.04rem}
small,summary{color:#41635a}
nav,form,.controls,header{display:flex;align-items:center;gap:.6rem;flex-wrap:wrap}
header,.controls{justify-content:space-between;margin-bottom:1.4rem}
a,button,select{font:inherit;padding:.48rem .75rem;border:1px solid #b7c6bc;background:white;color:inherit;border-radius:.55rem;text-decoration:none;cursor:pointer}
[aria-current],button{background:#145749;color:white}
:focus-visible{outline:3px solid #a54b13;outline-offset:2px}
.board{display:grid;grid-template-columns:repeat(4,1fr);gap:1rem}
article{background:white;border:1px solid #dce3da;border-radius:.75rem;padding:1rem;margin-bottom:.75rem}
details{margin-top:.7rem}summary{cursor:pointer;font-weight:600}
strong{color:#93400d}b{color:#126349}
aside{padding:1rem;background:#dbece1;border-radius:.75rem;margin:1rem 0}
.track{background:#edf0eb;height:.7rem;position:relative;margin:.65rem 0}
i{position:absolute;background:#217767;height:100%;border-radius:4px}
mark{position:absolute;width:4px;height:150%;top:-25%;background:#b95314}
.line{display:grid;grid-template-columns:1fr 1fr;gap:1rem}
@media(max-width:960px){.board{grid-template-columns:repeat(2,1fr)}}
@media(max-width:600px){.board,.line{display:block}body{padding:1rem}select{max-width:100%}}
`
const flags = item => `${item.delayed ? '<strong>Delayed</strong> ' : ''}${item.conflict ? '<strong>Status disputed</strong>' : ''}`

function chart(items, synced) {
  const days = items.flatMap(i => [i.started, i.target, i.available]).filter(Boolean)
  days.push(synced.slice(0, 10))
  days.sort()
  const first = Date.parse(days[0])
  const unit = 100 / ((Date.parse(days.at(-1)) - first) / 86400000 + 1)
  const x = day => unit * (Date.parse(day) - first) / 86400000
  return {
    legend: `<p>${days[0]} — ${days.at(-1)} · Green bar = observed span · Orange tick = confirmed plan</p>`,
    bar: item => {
      const end = item.available || synced.slice(0, 10)
      const span = item.started ? `<i style="left:${x(item.started)}%;width:${x(end)-x(item.started)+unit}%"></i>` : ''
      const tick = item.target ? `<mark style="left:${x(item.target)+unit/2}%"></mark>` : ''
      return `<div class="track">${span}${tick}</div>${item.started ? `Observed ${item.started} – ${end}` : 'No recorded start'}`
    }
  }
}

export function page(snapshot, params) {
  const { name, synced, stale, failed, compared, items } = snapshot
  const views = ['Board', 'List', 'Gantt']
  const areas = ['All areas', ...new Set(items.map(i => i.area))]
  const statuses = ['All stages', ...stages]
  const view = params.get('view') ?? views[0]
  const area = params.get('area') ?? areas[0]
  const status = params.get('status') ?? statuses[0]
  if (!views.includes(view) || !areas.includes(area) || !statuses.includes(status)) return null
  const visible = items.filter(i => (area === areas[0] || i.area === area) && (status === statuses[0] || i.status === status))
    .sort((a,b) => a.area.localeCompare(b.area))
  const timeline = chart(visible, synced)
  const cards = rows => rows.map(i => `
    <article class="${view === 'Board' ? '' : 'line'}">
      <div><small>${i.area} · ${i.type}</small>
      <h3>${i.title}</h3>${i.status} ${i.available || ''} ${flags(i)}
      <p><b>${i.changes.join(' · ')}</b></p>
      <details><summary>Details</summary><ol>${i.history.map(h =>
        `<li>${h.day} · ${h.title} · ${h.status} ${flags(h)}</li>`).join('')}</ol></details></div>
      <div>${view === 'Gantt' ? timeline.bar(i) : ''}
      <p>${i.target ? 'Planned ' + i.target : i.available ? '' : 'No planned date'}</p>
      <b>Next step</b><br>${i.next}</div>
    </article>`).join('')
  const select = (key, values, selected) => `<select name="${key}" aria-label="${key}">${values.map(v =>
    `<option${selected === v ? ' selected' : ''}>${v}</option>`).join('')}</select>`
  const summary = ['Newly available', 'New delay', 'Added', 'Updated'].map(change => {
    const titles = visible.filter(i => i.changes.includes(change)).map(i => i.title)
    return titles.length ? `<div><b>${change}</b> · ${titles.join(', ')}</div>` : ''
  }).join('')
  return `<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
    <title>${name} · Staff preview</title><style>${css}</style>
    <header><div><small>STAFF WORKBOARD / SYNTHETIC PREVIEW</small><h1>${name}</h1></div>
    <div>Last successful sync<br>${synced.slice(0,16).replace('T',' ')} UTC<br>
    <strong>${failed ? 'Sync failed. ' : ''}${stale ? 'Stale data' : ''}</strong></div></header>
    <main><aside><h2>Since the previous daily snapshot</h2>${compared ? summary || 'No changes in this selection.' : 'No previous snapshot yet.'}</aside>
    <div class="controls"><nav>${views.map(v => `<a href="?view=${v}&amp;area=${encodeURIComponent(area)}&amp;status=${encodeURIComponent(status)}"${v === view ? ' aria-current="page"' : ''}>${v}</a>`).join('')}</nav>
    <form><input type="hidden" name="view" value="${view}">${select('area',areas,area)}${select('status',statuses,status)}<button>Apply</button></form></div>
    ${!visible.length ? 'No matching work.' : view === 'Board' ? `<div class="board">${stages.map(s => {
      const rows = visible.filter(i => i.status === s)
      return `<section><h2>${s} · ${rows.length}</h2>${cards(rows)}</section>`
    }).join('')}</div>` : (view === 'Gantt' ? timeline.legend : '') + cards(visible)}
    </main></html>`
}

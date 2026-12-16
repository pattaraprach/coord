import { createInterface } from 'node:readline'

export async function connectTools(child) {
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
  let id = 0
  const send = (data) => child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...data }) + '\n')
  async function rpc(method, params) {
    send({ id: ++id, method, params })
    const line = await lines.next()
    if (line.done) throw Error('Coord disconnected during handoff. Read resume again.')
    const response = JSON.parse(line.value)
    if (response.id !== id) throw Error('Unexpected Coord response')
    return response
  }
  const init = await rpc('initialize', {
    protocolVersion: '2025-06-18',
    capabilities: {},
    clientInfo: { name: 'coord-feedback', version: '1' }
  })
  if (!init.result?.capabilities?.tools) throw Error('Coord tools unavailable')
  send({ method: 'notifications/initialized' })
  const tools = (await rpc('tools/list', {})).result.tools
  const names = tools.map((tool) => tool.name).sort()
  return { child, tools, names, call: (name, args = {}) => rpc('tools/call', { name, arguments: args }) }
}

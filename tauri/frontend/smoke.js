import { createAudio } from '/dsh-closure/assets/src/audio.js'

const sleep = (ms) => new Promise(resolve => setTimeout(resolve, ms))

function check(value, message) {
  if (!value) throw new Error(message)
}

export async function smoke(pet, parameters, untouchedAtLoad) {
  const invoke = window.__TAURI__.core.invoke
  const linux = parameters.has('linux')
  const saved = await invoke('runtime_settings')
  const agents = [['codex', 'Codex']]
  if (linux) agents.push(['opencode', 'OpenCode'])
  else agents.push(['dsh', 'DSH'], ['workbuddy', 'WorkBuddy'], ['antigravity', 'Antigravity'])
  for (const key of ['themeEnabled', ...agents.map(([agent]) => agent + 'Linked'), 'showOutsideCodex', 'startAtLogin']) {
    const enabled = !saved[key]
    check((await invoke('set_runtime_setting', { key, enabled })).ok, 'Runtime toggle did not save: ' + key)
    check((await invoke('runtime_settings'))[key] === enabled, 'Runtime toggle did not update: ' + key)
    check((await invoke('set_runtime_setting', { key, enabled: saved[key] })).ok, 'Runtime toggle did not restore: ' + key)
  }
  if (linux) {
    check((await invoke('set_runtime_setting', { key: 'opencodeLinked', enabled: saved.opencodeLinked })).ok, 'Runtime restore failed: opencodeLinked')
    check((await invoke('set_runtime_setting', { key: 'codexLinked', enabled: saved.codexLinked })).ok, 'Runtime restore failed: codexLinked')
  }
  const state = await invoke('linked_state')
  check(Array.isArray(state.closureCompanion.accounts) && state.turnEnd.seq === 0, 'Missing integration state')
  check(pet.debug.mode === (parameters.has('canvas') ? 'canvas' : 'gl'), 'Incorrect renderer')
  const frames = pet.debug.frames
  await sleep(300)
  if (parameters.has('linux')) {
    await checkLinuxDrag(pet, invoke)
    for (const [mode, animation] of [['thinking', 'Special_B'], ['outputting', 'Talk'], ['idle', null]]) {
      pet.applyState({ ...state, work: { active: mode !== 'idle', mode } })
      check(pet.layers.work === animation, 'Wrong pet animation for Codex ' + mode)
    }
  }
  check(pet.debug.frames > frames && pet.debug.hitMask.ready, 'Animation or hit mask did not start')
  pet.showBubble('博士，当然能用免单券摇奖！', 1000)
  const glyphs = await document.fonts.load('24px FusionPixel12', '然券摇奖')
  const bubbleText = document.querySelector('#dsh-closure-pet-bubble > div')
  check(glyphs.length === 1 && glyphs[0].status === 'loaded', 'Fusion Pixel did not load')
  check(bubbleText?.textContent.includes('摇奖') && getComputedStyle(bubbleText).fontFamily.includes('FusionPixel12'),
    'Bubble text did not render in Fusion Pixel')
  pet.openPanel()
  const panel = document.getElementById('dsh-closure-pet-settings')
  check(panel && getComputedStyle(panel).display === 'block' && panel.textContent.includes('退出桌宠'), 'Settings panel is unavailable')
  if (parameters.has('linux')) {
    const rect = panel.getBoundingClientRect()
    await waitForInput(invoke, rect.left + 20, rect.top + 20)
  }
  check(panel.firstElementChild?.querySelector('input[aria-label="启用主题"][type="checkbox"]'), 'Missing theme switch at the top of the menu')
  check(![...panel.querySelectorAll('summary')].some(element => element.textContent === '恢复原外观'), 'Old appearance restore menu is still present')
  if (linux) {
    for (const label of ['不启用', 'OpenCode', 'Codex']) {
      check(panel.querySelector(`button[aria-label="联动：${label}"]`), 'Missing ' + label + ' linkage switch option')
    }
    for (const [, name] of agents) {
      check(!panel.querySelector(`input[aria-label="${name} 联动"][type="checkbox"]`), name + ' should use the linkage switch')
    }
  } else {
    for (const [, name] of agents) check(panel.querySelector(`input[aria-label="${name} 联动"][type="checkbox"]`), name + ' linkage toggle is unavailable')
  }
  check(!panel.querySelector('input[aria-label="工具失败提示"]'), 'Old tool failure setting is still present')
  check(panel.textContent.includes('中键点击桌宠查看'), 'Account balance hint is missing')
  if (linux) {
    const slider = panel.querySelector('input[aria-label="状态栏字号"]')
    const opacity = panel.querySelector('input[aria-label="状态栏透明度"]')
    const bar = document.getElementById('dsh-closure-pet-status')
    const { statusFontSize, bubbleFontSize } = pet.settings
    check(slider && Number(slider.value) === statusFontSize, 'Missing status font control')
    const original = pet.settings
    for (const value of [0.55, 0, original.statusOpacity]) {
      opacity.value = String(value)
      opacity.dispatchEvent(new Event('input'))
      check(Number(getComputedStyle(bar).opacity) === value && pet.settings.opacity === original.opacity,
        'Status opacity should be independent of the pet')
      check(JSON.parse(localStorage.getItem('dshcl-settings')).statusOpacity === value, 'Status opacity was not saved')
    }
    for (const size of [24, 12, statusFontSize]) {
      slider.value = String(size)
      slider.dispatchEvent(new Event('input'))
      check(getComputedStyle(bar).fontSize === size + 'px' && pet.settings.bubbleFontSize === bubbleFontSize,
        'Status font should update independently of dialogue')
      check(JSON.parse(localStorage.getItem('dshcl-settings')).statusFontSize === size, 'Status font was not saved')
    }
    for (const [label, key] of [['OpenCode', 'opencodeLinked'], ['Codex', 'codexLinked'], ['不启用', null]]) {
      const button = panel.querySelector(`button[aria-label="联动：${label}"]`)
      for (let attempt = 0; button.disabled && attempt < 40; attempt++) await sleep(25)
      button.click()
      let updated
      const selected = current => key
        ? current[key] && !current[key === 'codexLinked' ? 'opencodeLinked' : 'codexLinked']
        : !current.codexLinked && !current.opencodeLinked
      for (let attempt = 0; attempt < 40; attempt++) {
        updated = await invoke('runtime_settings')
        if (selected(updated) && !button.disabled) break
        await sleep(25)
      }
      check(selected(updated), 'Linkage switch did not select ' + label)
      check(button.getAttribute('aria-pressed') === 'true', 'Linkage switch did not mark ' + label)
      const activeAgent = label === 'OpenCode' ? 'opencode' : label === 'Codex' ? 'codex' : null
      for (const [agent, name] of agents) {
        const shown = getComputedStyle(panel.querySelector(`[data-agent-status="${agent}"]`).parentElement).display !== 'none'
        check(shown === (agent === activeAgent), 'Only the selected linkage status should be shown for ' + name)
      }
    }
  }
  const done = [...panel.querySelectorAll('button')].find(button => button.textContent === '完成')
  check(done, 'The settings Done button is unavailable')
  const statusHidden = agent => {
    const status = panel.querySelector(`[data-agent-status="${agent}"]`)
    return !status || getComputedStyle(status.parentElement).display === 'none'
  }
  for (const [agent, name] of agents) {
    if (linux) {
      const option = panel.querySelector(`button[aria-label="联动：${name}"]`)
      for (let attempt = 0; option.disabled && attempt < 40; attempt++) await sleep(25)
      option.click()
      for (let attempt = 0; statusHidden(agent) && attempt < 40; attempt++) await sleep(25)
    }
    const status = panel.querySelector(`[data-agent-status="${agent}"]`)
    const launch = status?.nextElementSibling
    check(getComputedStyle(status.parentElement).display !== 'none', 'Selected linkage status is hidden for ' + name)
    check(status?.textContent === name + '：等待连接' && launch?.getAttribute('aria-label') === '启动 ' + name,
      'Missing adjacent launch button for ' + name)
    check(getComputedStyle(launch).backgroundColor === getComputedStyle(done).backgroundColor
      && getComputedStyle(launch).borderRadius === getComputedStyle(done).borderRadius
      && getComputedStyle(launch).padding === getComputedStyle(done).padding,
    'Launch button styling differs from Done for ' + name)
    const key = agent + 'Linked'
    for (let attempt = 0; launch.disabled && attempt < 40; attempt++) await sleep(25)
    launch.click()
    let updated
    for (let attempt = 0; attempt < 40; attempt++) {
      updated = await invoke('runtime_settings')
      if (updated[key] && !launch.disabled) break
      await sleep(25)
    }
    check(updated[key], 'Launch did not enable linkage for ' + name)
    check((await invoke('set_runtime_setting', { key, enabled: saved[key] })).ok, 'Could not restore ' + name)
  }
  if (linux) {
    check((await invoke('set_runtime_setting', { key: 'opencodeLinked', enabled: saved.opencodeLinked })).ok, 'Could not restore OpenCode linkage')
    check((await invoke('set_runtime_setting', { key: 'codexLinked', enabled: saved.codexLinked })).ok, 'Could not restore Codex linkage')
  }
  check([panel, ...panel.querySelectorAll('button')].every(node => getComputedStyle(node).fontFamily.includes('FusionPixel12')),
    'Settings panel text is missing Fusion Pixel')
  pet.closePanel()
  check(untouchedAtLoad, 'Smoke requires an untouched document')
  const audio = createAudio(() => ({ sound: true, volume: 0.011, voice: true, voiceVolume: 0, voiceLanguage: 'zh' }))
  let duration
  check(await audio.playVoice('a34', value => { duration = value }, true), 'Native voice could not start')
  check(duration > 500 && audio.getVoiceState()?.volume === 0, 'Native voice duration or mute setting is incorrect')
  check(audio.getState().ctx === 'native', 'Expected native effects')
  for (const name of ['coin', 'click', 'fail', 'turnfail', 'coin']) {
    check(await audio.playSound(name), 'Native sound failed: ' + name)
  }
  check(audio.getVoiceState()?.volume === 0, 'Effects interrupted voice preview')
  audio.stopPreview()
  check(!audio.getVoiceState(), 'Native voice preview did not stop')

  pet.hideBubble()
  const accounts = [{
    host: 'codex', name: 'Codex', connected: true, source: 'official',
    quota: [{ minutes: 300, remaining: 76.5 }],
    credits: { balance: '42' },
  }, {
    host: 'workbuddy', name: 'WorkBuddy', connected: true, accountStatus: 'ready', credits: {balance:'0'},
  }, {
    host: 'antigravity', name: 'Antigravity', connected: true, accountStatus: 'ready',
    quota: [{ minutes: 10080, remaining: 60 }],
  }]
  const accountLines = ['5小时额度还剩76.5%', 'ChatGPT积分还剩42', 'WorkBuddy积分还剩0', 'Antigravity7天额度还剩60%']
  if (parameters.has('linux')) {
    accounts.push({ host: 'opencode', name: 'OpenCode', connected: true, quota: [] })
    accountLines.push('OpenCode：暂不查询账户额度')
  }
  pet.applyState({
    ...state,
    closureCompanion: { ...state.closureCompanion, tokenUsage: { turn: 0, total: 4500 }, accounts },
  })
  const canvas = document.querySelector('#dsh-closure-pet canvas')
  const bounds = canvas.getBoundingClientRect()
  let hit
  for (let y = Math.max(bounds.top, 0); y < Math.min(bounds.bottom, innerHeight) && !hit; y += 4) {
    for (let x = Math.max(bounds.left, 0); x < Math.min(bounds.right, innerWidth); x += 4) {
      if (pet.hitTest(x, y)) {
        hit = { clientX: x, clientY: y }
        break
      }
    }
  }
  check(hit, 'Could not find a desktop pet hit point for the quota test')
  function middleClick() {
    canvas.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 1, ...hit }))
    return bubbleText.textContent.replace(/\s+/g, '')
  }
  const displayed = middleClick()
  check(accountLines.every(line => displayed.includes(line)),
    'Middle click did not show all connected account balances')
  check(displayed.includes('这轮用了0Token') && displayed.includes('这段对话共用了4,500Token')
    && displayed.split('Token').length === 3, 'Middle click did not show the focused conversation usage exactly once')
  pet.applyState({
    ...state,
    closureCompanion: { ...state.closureCompanion, host: 'dsh', tokenUsage: { total: 5, turn: null, scope: 'observed' } },
  })
  const partial = middleClick()
  check(partial.includes('本次联动已统计5Token') && !partial.includes('这段对话共用了') && !partial.includes('这轮用了'),
    'Partial DSH usage is presented as a complete conversation or turn')
  pet.applyState(state)
  const empty = middleClick()
  check(empty.includes('还没有连接应用') && !empty.includes('Token'), 'Middle click did not clear previous usage and show the empty state')
  pet.hideBubble()
  if (parameters.has('linux')) {
    const bar = document.getElementById('dsh-closure-pet-status')
    const text = () => bar.hidden ? '' : bar.textContent
    const message = () => document.querySelector('#dsh-closure-pet-progress > div')?.textContent.replaceAll('\n', '')
    const codex = { startedAt: Date.now() - 61000, count: 3, action: 'fileChange' }
    pet.applyState({ ...state, work: { active: true, mode: 'thinking', codex } })
    check(/^1:\d\d 思考中\n修改了文件 #3$/.test(text()), 'Missing live Codex activity')
    const progress = { note: '我在检查拖动时的画面。', detail: { kind: 'fileChange', label: 'bubble.js' } }
    const update = () => pet.applyState({ ...state, work: { active: true, mode: 'thinking', codex: { ...codex, progress } } })
    update()
    check(message() === progress.note && text().endsWith('\n修改了 bubble.js'), 'Codex message mixed with status')
    progress.detail = { kind: 'fileRead', label: 'main.js' }
    update()
    check(text().endsWith('\n查看了 main.js'), 'Missing file read description')
    progress.detail = { kind: 'fileChange', label: 'very-long-filename-for-testing-status-bar-overflow.js' }
    update()
    await sleep(360)
    const compact = bar.getBoundingClientRect()
    check(compact.width <= canvas.offsetWidth && bar.scrollWidth > bar.clientWidth && text().split('\n').length === 2,
      'Long activity must stay within the pet width')
    pet.showBubble('博士，今天也辛苦啦！', 3000)
    await sleep(380)
    const upper = document.getElementById('dsh-closure-pet-progress')
    const lower = document.getElementById('dsh-closure-pet-bubble')
    const badge = document.getElementById('dsh-closure-pet-working')
    check(badge?.checkVisibility() && badge.getBoundingClientRect().width > 0, 'Missing work badge')
    function checkTerminal() {
      const surface = window.closureCompanion.statusCanvas
      const row = bar.parentElement.getBoundingClientRect()
      const icon = badge.getBoundingClientRect()
      const frame = bar.getBoundingClientRect()
      check(icon.right < frame.left && Math.abs(icon.top + icon.height / 2 - frame.top - frame.height / 2) < 1,
        'Terminal should sit next to the status box')
      const pixel = (x, y) => surface.getContext('2d').getImageData(
        Math.floor((x - row.left) * devicePixelRatio), Math.floor((y - row.top) * devicePixelRatio), 1, 1).data
      const screen = pixel(icon.left + 18, icon.top + 12)
      check(screen[0] === 65 && screen[1] === 57 && screen[2] === 87, 'Missing terminal screen')
      check(pixel(frame.left + 1, frame.top + 1)[3] === 0 && pixel(frame.left + 10, frame.top + 1)[3] === 255,
        'Status frame must have stepped corners and a solid outline')
    }
    checkTerminal()
    const savedOpacity = pet.settings.statusOpacity
    for (const value of [0.55, 0, savedOpacity]) {
      pet.setSettings({ statusOpacity: value })
      const expected = value === 0 ? null : Math.round(value * 255)
      let alpha
      for (let i = 0; i < 30; i++) {
        await sleep(30)
        alpha = (await invoke('smoke_preview'))?.[3]
        if (alpha === expected) break
      }
      check(alpha === expected, 'Wrong native status alpha ' + alpha + ', expected ' + expected)
    }
    const checkStack = () => {
      check(upper.getBoundingClientRect().bottom < lower.getBoundingClientRect().top, 'Voice bubble must stay below Codex')
      check(lower.textContent === '博士，今天也辛苦啦！' && message() === progress.note, 'Speech and progress were mixed')
      const rect = bar.parentElement.getBoundingClientRect()
      const petRect = canvas.getBoundingClientRect()
      check(rect.width > 0 && rect.left >= petRect.left && rect.right <= petRect.right &&
        rect.top >= petRect.bottom && rect.bottom <= innerHeight &&
        Math.abs(rect.left + rect.width / 2 - petRect.left - petRect.width / 2) < 1,
        'Status must be centered below the pet and within the screen')
    }
    checkStack()
    const at = canvas.getBoundingClientRect()
    const send = (kind, y) => window.closureCompanion.petPointer(kind, 1,
      (at.left + at.width / 2) * devicePixelRatio, y * devicePixelRatio)
    send(0, at.top + at.height / 2)
    send(2, at.height / 2 + 12)
    await sleep(100)
    checkStack()
    check(upper.getBoundingClientRect().top >= bar.getBoundingClientRect().bottom &&
      lower.getBoundingClientRect().bottom <= innerHeight, 'Bubble stack clipped near top edge ' + JSON.stringify([at, canvas.getBoundingClientRect(), upper.getBoundingClientRect(),lower.getBoundingClientRect(),innerHeight]))
    send(2, at.top + at.height / 2)
    send(1, at.top + at.height / 2)
    await sleep(320)
    checkStack()
    const wide = bar.getBoundingClientRect().width
    progress.detail = { kind: 'commandExecution', label: 'cargo test', running: true }
    update()
    checkStack()
    check(text().endsWith('\n正在执行命令 cargo test'), 'Missing current test target')
    const widths = []
    for (let i = 0; i < 13; i++) {
      await sleep(30)
      widths.push(bar.getBoundingClientRect().width)
    }
    const narrow = widths.at(-1)
    check(widths.some(width => width > narrow && width < wide) && Math.min(...widths) < narrow - 1,
      'Status width should ease past the target and settle: ' + widths)
    pet.showBubble('博士，今天也辛苦啦！', 750)
    const stackedTop = upper.getBoundingClientRect().top
    await sleep(990)
    const movingTop = upper.getBoundingClientRect().top
    await sleep(350)
    check(stackedTop < movingTop && movingTop < upper.getBoundingClientRect().top,
      'Progress must glide into the space left by speech')
    pet.showBubble('博士，今天也辛苦啦！', 8000)
    for (let i = 0; i < 5; i++) {
      await sleep(1050)
      update()
    }
    check(upper.style.opacity === '0' && lower.style.opacity === '1', 'Unchanged progress should hide independently')
    check(badge.checkVisibility(), 'Work badge disappeared with progress')
    const mirror = pet.settings.mirror
    pet.setSettings({ mirror: 'always' })
    await sleep(350)
    checkTerminal()
    pet.setSettings({ mirror })
    progress.detail = { kind: 'commandExecution', label: 'cargo test', failed: true }
    update()
    check(upper.style.opacity === '0', 'Tool updates must not reopen the message')
    check(text().endsWith('\n命令执行失败 cargo test'), 'Missing failed test label')
    progress.detail.failed = false
    update()
    check(text().endsWith('\n执行了命令 cargo test'), 'Missing command description')
    progress.note = '检查完成。'
    update()
    check(upper.style.opacity === '1' && message() === progress.note, 'New message did not restore the bubble')
    pet.applyState({ ...state, work: { active: true, mode: 'outputting', codex } })
    check(text().includes('正在回复'), 'Missing Codex output status')
    pet.applyState({ ...state, work: { active: true, mode: 'thinking', codex: { ...codex, waiting: true } } })
    check(text().includes('等你回复'), 'Missing Codex question')
    check(!badge.checkVisibility(), 'Work badge visible while waiting')
    const focused = { ...state, closureCompanion: { ...state.closureCompanion, focusKey: 'chat' } }
    pet.applyState({ ...focused, work: { active: true, mode: 'thinking', codex } })
    pet.applyState({ ...focused, turnEnd: { seq: 1, kind: 'completed', host: 'codex' } })
    check(text().includes('本轮已完成') && !text().includes('修改了文件'), 'Missing Codex completion')
    check(pet.layers.overlay === 'Happy', 'Missing completion celebration')
    check(!badge.checkVisibility(), 'Work badge visible after completion')
    pet.applyState({ ...focused, turnEnd: { seq: 2, kind: 'interrupted', host: 'codex' } })
    check(text().includes('本轮已中断'), 'Missing interrupted status')
    pet.applyState({ ...focused, turnEnd: { seq: 3, kind: 'error', host: 'codex' } })
    check(text().includes('本轮出错'), 'Missing failed status')
    pet.applyState({ ...focused, work: { active: true, mode: 'thinking', opencode: { ...codex, action: 'fileRead' } } })
    check(text().includes('查看了文件'), 'Missing OpenCode activity')
    pet.applyState({ ...focused, turnEnd: { seq: 4, kind: 'completed', host: 'opencode' } })
    check(text().includes('本轮已完成'), 'Missing OpenCode completion')
    await sleep(360)
    const raised = canvas.getBoundingClientRect().top
    pet.applyState(state)
    await sleep(100)
    const falling = canvas.getBoundingClientRect().top
    await sleep(280)
    const rested = canvas.getBoundingClientRect().top
    check(raised < falling && falling < rested, 'Pet should glide down after status closes: ' + [raised, falling, rested])
  }
}

function passesThrough(invoke, x, y) {
  return invoke('smoke_cursor_passthrough', { point: [x, y].map(v => Math.round(v * devicePixelRatio)) })
}

async function waitForInput(invoke, x, y) {
  for (let i = 0; i < 40; i++) {
    if (!await passesThrough(invoke, x, y)) return
    await sleep(25)
  }
  throw new Error('Missing X11 input region at ' + x + ', ' + y)
}

async function checkLinuxDrag(pet, invoke) {
  const canvas = document.querySelector('#dsh-closure-pet canvas')
  const before = canvas.getBoundingClientRect()
  const x = before.left + before.width / 2
  const y = before.top + before.height / 2
  check(pet.hitTest(x, y), 'Drag origin misses pet')
  check(await passesThrough(invoke, 2, 2), 'Blank area intercepts input')
  await waitForInput(invoke, x, y)
  const send = (type, clientX) => window.closureCompanion.petPointer(
    ['pointerdown', 'pointerup', 'pointermove'].indexOf(type), 1, clientX * devicePixelRatio, y * devicePixelRatio)
  const preview = await invoke('smoke_preview')
  const idle = new Set()
  for (let i = 0; i < 30 && idle.size < 4; i++) {
    await sleep(60)
    const sample = await invoke('smoke_preview')
    check(sample?.[1] === preview[1], 'Pet window changed during idle animation')
    idle.add(sample[2])
  }
  check(idle.size >= 4, 'Pet stopped animating before drag')
  send('pointerdown', x)
  send('pointermove', x - 20)
  const frames = new Set()
  for (let i = 0; i < 30 && frames.size < 4; i++) {
    send('pointermove', x - 20 - (i % 10) * 2)
    await sleep(60)
    const sample = await invoke('smoke_preview')
    if (!sample) continue
    check(sample[1] === preview[1], 'Drag window was recreated during animation')
    frames.add(sample[2])
  }
  check(frames.size >= 4, 'Native drag preview stopped animating')
  for (let i = 21; i <= 40; i++) send('pointermove', x - i)
  const target = Math.round((before.left - 40) * devicePixelRatio)
  let moved = false
  for (let i = 0; i < 20; i++) {
    await sleep(15)
    const sample = await invoke('smoke_preview')
    if (sample?.[1] === preview[1] && Math.abs(sample[0] - target) <= 1) {
      moved = true
      break
    }
  }
  check(moved, 'Animated drag preview missed the last pointer position')
  send('pointerup', x - 40)
  await sleep(300)
  check((await invoke('smoke_preview'))?.[1] === preview[1], 'Pet window changed after release')
  check(Math.abs(canvas.getBoundingClientRect().left - before.left + 40) < 2, 'Short drag snapped back')
  await waitForInput(invoke, x - 40, y)
}

export async function checkCursor(pet, { start, isPassingThrough, inspect }) {
  const waitFor = async (passingThrough, message) => {
    const deadline = performance.now() + 2000
    while (performance.now() < deadline) {
      if (await isPassingThrough() === passingThrough) return
      await sleep(25)
    }
    throw new Error(message)
  }

  check(await isPassingThrough(), 'Overlay intercepts input before hit testing')
  pet.openPanel()
  const panel = document.getElementById('dsh-closure-pet-settings')
  const bounds = panel.getBoundingClientRect()
  const inside = { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 }
  check(panel.contains(document.elementFromPoint(inside.x, inside.y)), 'Panel center is outside the hit-test viewport: ' + JSON.stringify({ inside, innerWidth, innerHeight, bounds }))
  inspect(() => inside)
  await start()
  await waitFor(false, 'Settings panel does not accept input')
  inspect(() => ({ x: -1, y: -1 }))
  await waitFor(true, 'Blank area does not pass input through')
  inspect(() => inside)
  await waitFor(false, 'Settings panel does not regain input')
  inspect(() => undefined)
  await waitFor(true, 'Overlay intercepts input after the renderer stops replying')
  inspect(() => inside)
  await waitFor(false, 'Settings panel does not regain input after a lost cursor reply')
}

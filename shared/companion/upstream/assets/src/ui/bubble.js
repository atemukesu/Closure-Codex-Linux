// dsh-closure-pet — 像素气泡（工厂）
//
// 结构：一个 fixed 容器里放「SVG 背景（像素边框 + 硬阴影）+ 文本层」，
// 文本用 Fusion Pixel 12px 像素字体；整体 pointer-events:none，不挡下面 UI。
// 依赖注入：getState() 读 /state、pet、size()、settings。

import { PET_FONT, loadPetFont } from '../core/font.js'
import { bubblePath, FRAME_INK, FRAME_SHADOW, FRAME_SHADOW_ALPHA } from './bubble-frame.js'

import { dialogue } from '../core/dialogue.js'
import { BUBBLE_FONT_MIN, normalizeSettings, getStandaloneVoiceQueue, getVoiceQueues } from '../shared/protocol.js'
import { createVoiceRotation } from '../core/voice-rotation.js'

export function quotaLines(state) {
  const companion = state?.closureCompanion
  const lines = Array.isArray(companion?.accounts)
    ? companion.accounts.filter(account => account.connected === true).flatMap(accountLines)
    : modelQuotaLines(companion)
  const usage = companion?.tokenUsage
  if (Number.isSafeInteger(usage?.turn) && usage.turn >= 0) {
    lines.push(`这轮用了 ${usage.turn.toLocaleString('zh-CN')} Token`)
  }
  if (Number.isSafeInteger(usage?.total) && usage.total >= 0) {
    const observed = usage.scope === 'observed' || (companion.host === 'dsh' && usage.scope !== 'conversation')
    const label = observed ? '本次联动已统计' : '这段对话共用了'
    lines.push(`${label} ${usage.total.toLocaleString('zh-CN')} Token`)
  }
  return lines
}

function accountLines(account) {
  const prefix = account.name || account.host
  if (account.host === 'workbuddy' && account.credits) {
    return [`WorkBuddy 积分${account.credits.unlimited ? '不限量' : '还剩 ' + account.credits.balance}`]
  }
  if (account.host === 'dsh' && account.accountStatus === 'ready') {
    const walletLine = (wallet, bonus) => `DSH ${bonus ? '赠送余额' : '官方余额'} ${Number(wallet.balance).toLocaleString('zh-CN', { minimumFractionDigits: 2, maximumFractionDigits: 6 })} ${wallet.currency}`
    const result = [...(account.wallets || []).map(v => walletLine(v, false)), ...(account.bonusWallets || []).map(v => walletLine(v, true))]
    return result.length ? result : ['DSH 官方余额：暂无钱包']
  }
  if (account.host === 'codex') {
    const values = modelQuotaLines(account)
    return values.length ? values.map(line => prefix + ' ' + line) : ['Codex：官方账户额度暂不可用']
  }
  if (account.host === 'antigravity') {
    if (account.accountStatus === 'disconnected') return ['Antigravity：等待额度连接']
    const values = modelQuotaLines({ quota: account.quota })
    return values.length ? values.map(line => prefix + ' ' + line) : ['Antigravity：模型额度暂不可用']
  }
  if (account.host === 'opencode') {
    return ['OpenCode：暂不查询账户额度']
  }
  const message = { 'signed-out': '未登录官方账号', unavailable: '官方余额暂不可用', disconnected: '等待连接', checking: '正在查询余额' }[account.accountStatus] || '等待官方余额'
  return [`${prefix}：${message}`]
}

function modelQuotaLines(companion) {
  const lines = []
  for (const { minutes, remaining } of companion?.quota || []) {
    const window = minutes % 1440 === 0 ? minutes / 1440 + ' 天'
      : minutes % 60 === 0 ? minutes / 60 + ' 小时' : minutes + ' 分钟'
    lines.push(`${window}额度还剩 ${Math.round(remaining * 10) / 10}%`)
  }
  if (companion?.credits) {
    lines.push(`ChatGPT 积分${companion.credits.unlimited ? '不限量' : '还剩 ' + companion.credits.balance}`)
  }
  return lines
}

export function createBubble(deps) {
  const voice = createLayer(deps, false, arrange)
  const progress = createLayer(deps, true, arrange)
  const layers = [progress, voice]
  let previous = []
  let snapUntil = 0

  function follow(duration) {
    const layer = voice.isShown() ? voice : progress
    layer.follow(duration)
  }

  let noteKey
  let noteTimer
  let endTimer
  const bar = deps.status
  const actions = {
    commandExecution: ['执行', '命令'], fileChange: ['修改', '文件'], fileRead: ['查看', '文件'],
    webSearch: ['搜索', '网页'], mcpToolCall: ['调用', '工具'], imageView: ['查看', '图片'],
    imageGeneration: ['生成', '图片'], contextCompaction: ['整理', '上下文'],
  }

  function syncTask(work, end, focusChanged) {
    const info = work?.active && (work.codex || work.opencode)
    if (info || end || focusChanged) {
      clearTimeout(endTimer)
      bar.hidden = !(info || end) || !deps.settings.bubble
    }
    if (!info) {
      noteKey = null
      if (progress.isShown()) progress.hide()
      if (end && deps.settings.bubble) {
        deps.statusText.textContent = end === 'completed' ? '本轮已完成' : end === 'error' ? '本轮出错' : '本轮已中断'
        bar.style.backgroundColor = end === 'completed' ? '#d6f8df' : '#ffdedc'
        bar.hidden = false
        endTimer = setTimeout(() => {
          bar.hidden = true
          deps.refreshStatus()
        }, 8000)
      }
      return
    }

    const { note, detail } = info.progress || {}
    if (deps.settings.bubble) {
      const phase = info.waiting ? '等你回复' : work.mode === 'outputting' ? '正在回复' : '思考中'
      const seconds = Math.max(0, Math.floor((Date.now() - info.startedAt) / 1000))
      const elapsed = info.startedAt ? Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0') + ' ' : ''
      const lines = [elapsed + phase]
      const action = actions[detail?.kind ?? info.action]
      if (action) {
        const [verb, noun] = action
        const label = detail?.label?.replace(/\s+/g, ' ').trim()
        const target = label || (info.count > 0 ? '#' + info.count : '')
        const object = noun === '文件' && label ? '' : noun
        const description = detail?.failed ? object + verb + '失败'
          : detail?.running ? '正在' + verb + object : verb + '了' + object
        lines.push(target ? description + ' ' + target : description)
      }
      deps.statusText.textContent = lines.join('\n')
      bar.style.backgroundColor = info.waiting ? '#fff0be' : detail?.failed ? '#ffdedc' : '#daf2ff'
      bar.hidden = false
    }

    // Only a new public message may start or extend the five-second popup.
    const key = JSON.stringify([info.startedAt, note])
    if (!focusChanged && noteKey === key) return
    noteKey = key
    clearTimeout(noteTimer)
    if (note && !document.hidden && deps.settings.bubble) {
      progress.show(null, null, note, 'task')
      noteTimer = setTimeout(progress.hide, 5000)
    } else if (progress.isShown()) progress.hide()
  }

  function arrange() {
    if (!deps.pet.pos) return
    const visible = layers.filter(layer => layer.isShown())
    if (!visible.length) {
      previous = visible
      return
    }
    const bounds = deps.getPetBounds?.() ?? {
      left: deps.pet.pos.x, top: deps.pet.pos.y, width: deps.size().w, height: deps.size().h,
    }
    // Let the departing bubble shrink before its neighbour moves into the gap.
    const delay = visible.length < previous.length ? 120 : 0
    const gap = 10
    const height = visible.reduce((sum, layer) => sum + layer.height(), 0) + gap * (visible.length - 1)
    const tracking = deps.isDragging?.() || performance.now() < snapUntil
    // Aim at the final Y during a lift, even on the first frame of the host transition.
    const petTop = tracking ? bounds.top : Math.min(bounds.top, Math.round(deps.pet.pos.y))
    const retained = previous
    const stackChanged = visible.length !== previous.length
    const place = (layer, top, below, scale = 1) =>
      layer.place(center, top, below, scale, !tracking && retained.includes(layer), stackChanged, delay)
    previous = visible
    const above = petTop - 10
    const below = window.innerHeight - petTop - bounds.height - 10
    const center = bounds.left + bounds.width / 2
    // When neither side fits the stack, keep the pet between the two bubbles.
    if (visible.length === 2 && height > Math.max(above, below) &&
        progress.height() <= above && voice.height() <= below) {
      place(progress, petTop - progress.height() - 2, false)
      place(voice, petTop + bounds.height + 2, true)
      return
    }
    const under = height > above && below > above
    // Compact the pair on short displays before clamping to the viewport.
    const minScale = visible.length === 2 ? 0.5 : 0.55
    const scale = Math.min(1, Math.max(minScale, (under ? below : above) / height), (window.innerHeight - 16) / height)
    let top = under ? petTop + bounds.height + 2 : petTop - height * scale - 2
    top = Math.max(8, Math.min(top, window.innerHeight - height * scale - 8))
    for (const layer of visible) {
      place(layer, top, under, scale)
      top += (layer.height() + gap) * scale
    }
  }

  return {
    ...voice,
    syncTask(...args) {
      syncTask(...args)
      deps.refreshStatus()
    },
    isShown: () => layers.some(layer => layer.isShown()),
    refresh: () => layers.forEach(layer => { if (layer.isShown()) layer.refresh() }),
    follow,
    followDrag(duration = 0) {
      snapUntil = performance.now() + duration
      follow(duration)
    },
    hide() {
      bar.hidden = true
      deps.refreshStatus()
      layers.forEach(layer => layer.hide())
    },
    dispose() {
      clearTimeout(noteTimer)
      clearTimeout(endTimer)
      layers.forEach(layer => layer.dispose())
    },
  }
}

function createLayer(deps, isProgress, arrange) {
  var getState = deps.getState
  var pet = deps.pet
  var settings = deps.settings
  const audio = deps.audio

  // ————————————————————— 气泡（像素风）—————————————————————
  // 结构：一个 fixed 容器里放「SVG 背景（像素边框 + 硬阴影）+ 文本层」，
  // 默认 24px（像素字体的 2×）；字号与气泡宽度/留白可独立调整。
  var BUBBLE_SIZE = 24
  var BUBBLE_LINE = 28
  var BUBBLE_PAD = 12
  var BUBBLE_HIDE_MS = 5200
  var BUBBLE_CORNER = 6
  var TAIL_W = 14
  var TAIL_H = 10
  var bubbleEl = null
  var bubbleTextEl = null
  var bubbleTailEl = null
  var bubbleSvg = null
  var bubbleW = 0
  var bubbleH = 0
  var bubbleHideTimer = 0
  var bubbleTickTimer = 0
  var bubbleFollowRaf = 0
  var bubbleFollowUntil = 0
  var bubbleFrameKey = ''
  var fontsReady = false
  var fontLoad

  function stopFollowing() {
    if (bubbleFollowRaf) cancelAnimationFrame(bubbleFollowRaf)
    bubbleFollowRaf = 0
    bubbleFollowUntil = 0
  }

  function hideBubble() {
    const wasShown = bubbleShown
    stopFollowing()
    bubbleShown = false
    taskDialogueShown = false
    bubbleEventUntil = 0
    clearTimeout(bubbleHideTimer)
    if (!isProgress) audio.stopVoice()
    if (wasShown) {
      popBubbleOut()
      arrange()
    }
    if (bubbleTickTimer) { clearInterval(bubbleTickTimer); bubbleTickTimer = 0 }
  }
  var bubbleEventText = ''
  var bubbleEventUntil = 0
  var interactionText = ''
  const nextVoice = createVoiceRotation()
  var bubbleMode = 'info'


  function ensureFont() {
    if (fontLoad) return
    fontLoad = loadPetFont().then(function () {
      fontsReady = true
      if (bubbleShown) refreshBubble()
      if (bubbleTextEl) bubbleTextEl.style.visibility = 'visible'
    })
  }

  function ensureBubble() {
    if (bubbleEl) return
    bubbleEl = document.createElement('div')
    bubbleEl.id = isProgress ? 'dsh-closure-pet-progress' : 'dsh-closure-pet-bubble'
    bubbleEl.style.cssText = [
      'position:fixed', 'left:0', 'top:0', 'z-index:2147481999',
      'pointer-events:none', 'opacity:0',
      'transform-origin:center bottom',
      'filter:none',
    ].join(';')

    bubbleSvg = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
    bubbleSvg.setAttribute('shape-rendering', 'crispEdges')
    bubbleSvg.style.cssText = 'position:absolute;left:0;top:0;overflow:visible'
    bubbleEl.appendChild(bubbleSvg)

    bubbleTextEl = document.createElement('div')
    bubbleTextEl.style.cssText = [
      'position:absolute', 'white-space:pre', fontsReady ? 'visibility:visible' : 'visibility:hidden',
      'font-family:' + PET_FONT,
      'font-size:' + BUBBLE_SIZE + 'px',
      'line-height:' + BUBBLE_LINE + 'px',
      'color:#20232a', 'letter-spacing:0',
      '-webkit-font-smoothing:none', 'font-smooth:never',
      'text-rendering:geometricPrecision',
    ].join(';')
    bubbleEl.appendChild(bubbleTextEl)

    document.body.appendChild(bubbleEl)
  }

  var BUBBLE_MAX_W = 330 // 单行最大宽度（CSS px），按气泡大小与屏幕空间调整

  function measureText(text) {
    var cv = measureText._cv || (measureText._cv = document.createElement('canvas'))
    var ctx = cv.getContext('2d')
    ctx.font = BUBBLE_SIZE + 'px ' + PET_FONT
    return ctx.measureText(text).width
  }

  /** 按像素宽度折行：优先在空格处断（英文），中文按字符断 */
  function wrapText(text, maxWidth) {
    if (measureText(text) <= maxWidth) return [text]
    var out = []
    var cur = ''
    var lastSpace = -1
    for (var i = 0; i < text.length; i++) {
      var ch = text.charAt(i)
      if (cur && measureText(cur + ch) > maxWidth) {
        if (lastSpace > 0 && measureText(cur.slice(0, lastSpace)) > maxWidth * 0.45) {
          out.push(cur.slice(0, lastSpace))
          cur = cur.slice(lastSpace + 1) + ch
        } else {
          out.push(cur)
          cur = ch
        }
        lastSpace = -1
      } else {
        cur += ch
      }
      if (ch === ' ') lastSpace = cur.length - 1
    }
    if (cur) out.push(cur)
    return out
  }

  function renderBubble(lines, tailCenterX, tailUp) {
    ensureFont()
    ensureBubble()
    const appearance = normalizeSettings({ bubbleFontSize: settings.bubbleFontSize, bubbleScale: settings.bubbleScale })
    BUBBLE_PAD = Math.round(12 * appearance.bubbleScale)
    BUBBLE_CORNER = Math.max(4, Math.round(6 * appearance.bubbleScale))
    TAIL_W = Math.max(8, Math.round(14 * appearance.bubbleScale))
    TAIL_H = Math.max(6, Math.round(10 * appearance.bubbleScale))
    BUBBLE_SIZE = appearance.bubbleFontSize
    BUBBLE_MAX_W = Math.max(BUBBLE_FONT_MIN, Math.min(330 * appearance.bubbleScale,
      window.innerWidth - 16 - 6 - 4 - BUBBLE_PAD * 2))
    // 折行规则：
    //   1) 文本里**显式写的 `\n` 优先作为硬换行**（调用方自己控制分行）；
    //   2) 每段再按像素宽度软折行，避免单行把气泡拉得过宽。
    // 之前没有第 1 步：`\n` 被当成普通字符参与测量，整句按宽度硬切，
    // 于是"第二段"开头又被切一次，看起来像多空了一行。
    var wrapped, h
    do {
      BUBBLE_LINE = Math.ceil(BUBBLE_SIZE * 7 / 6)
      wrapped = []
      for (var li = 0; li < lines.length; li++) {
        var segments = String(lines[li]).split(/\r?\n/)
        for (var si = 0; si < segments.length; si++) {
          var parts = wrapText(segments[si], BUBBLE_MAX_W)
          for (var pi = 0; pi < parts.length; pi++) wrapped.push(parts[pi])
        }
      }
      h = wrapped.length * BUBBLE_LINE + BUBBLE_PAD * 2 + TAIL_H
      // Only reduce the displayed font when the requested layout cannot fit on screen.
      if (h + 6 <= window.innerHeight - 16 || BUBBLE_SIZE <= BUBBLE_FONT_MIN) break
      BUBBLE_SIZE--
    } while (true)
    lines = wrapped
    var widest = 0
    for (var i = 0; i < lines.length; i++) widest = Math.max(widest, measureText(lines[i]))
    var w = Math.ceil(widest) + BUBBLE_PAD * 2 + 4
    // 对齐到偶数像素，保证像素边缘清晰
    w = Math.ceil(w / 2) * 2
    h = Math.ceil(h / 2) * 2
    bubbleW = w
    bubbleH = h
    // 容器本身没有内容流（子元素全是绝对定位），必须显式给尺寸
    bubbleEl.style.width = (w + 6) + 'px'
    bubbleEl.style.height = (h + 6) + 'px'

    drawBubbleFrame(tailCenterX, tailUp)
    bubbleTextEl.style.fontSize = BUBBLE_SIZE + 'px'
    bubbleTextEl.style.lineHeight = BUBBLE_LINE + 'px'
    bubbleTextEl.style.left = (BUBBLE_PAD + 2) + 'px'
    bubbleTextEl.textContent = lines.join('\n')
  }

  // Moving the bubble only changes its frame and tail, never text measurement or wrapping.
  function drawBubbleFrame(tailCenterX, tailUp) {
    var w = bubbleW
    var h = bubbleH
    bubbleTextEl.style.top = ((tailUp ? TAIL_H : 0) + BUBBLE_PAD + 1) + 'px'
    var tailX = Math.round(Math.min(
      Math.max(8, (tailCenterX || w / 2) - TAIL_W / 2),
      w - TAIL_W - 8,
    ))
    const fill = isProgress ? '#daf2ff' : '#ffffff'
    var key = [fill, w, h, tailX, !!tailUp, BUBBLE_CORNER, TAIL_W, TAIL_H].join(':')
    if (key === bubbleFrameKey) return
    bubbleFrameKey = key
    bubbleSvg.setAttribute('width', String(w + 6))
    bubbleSvg.setAttribute('height', String(h + 6))
    bubbleSvg.setAttribute('viewBox', `0 0 ${w + 6} ${h + 6}`)
    const path = bubblePath(w, h, BUBBLE_CORNER, { x: tailX, up: tailUp, width: TAIL_W, height: TAIL_H })
    bubbleSvg.innerHTML =
      `<path d="${path}" fill="#000" fill-opacity="${FRAME_SHADOW_ALPHA}" transform="translate(${FRAME_SHADOW},${FRAME_SHADOW})"/>` +
      `<path d="${path}" fill="${fill}" stroke="${FRAME_INK}" stroke-width="2"/>`

  }

  function fmtMoney(value, currency) {
    if (value === null || value === undefined) return '--'
    var n = Number(value)
    if (!isFinite(n)) return '--'
    return (currency === 'USD' ? '$' : '¥') + n.toFixed(2)
  }

  /** HH:MM:SS（倒计时显示用） */
  function hhmmss(ms) {
    var totalMinutes = Math.max(0, Math.round(ms / 60000))
    var pad = function (n) { return String(n).padStart(2, '0') }
    var h = Math.floor(totalMinutes / 60)
    var m = totalMinutes % 60
    return pad(h) + '时' + pad(m) + '分'
  }
  function bubbleLines() {
    if (isProgress) return interactionText ? [interactionText] : []
    // 事件反馈期间**只显示反馈内容**，不掺余额/花费/峰谷
    if (bubbleEventText && Date.now() < bubbleEventUntil) {
      return [bubbleEventText, interactionText].filter(Boolean)
    }
    var lines = []
    var s = getState()
    if (bubbleMode === 'quota') {
      const usage = quotaLines(s)
      return usage.length ? usage : ['还没有连接应用，请在右键菜单开启联动。']
    }
    if (interactionText) return [interactionText]
    if (s?.closureCompanion) return lines
    var b = s && s.balance
    if (b && b.ok) {
      lines.push('余额 ' + fmtMoney(b.total, b.currency) + (b.low ? ' 要花光了哦！' : '') + (b.stale ? ' 未刷新' : ''))
    } else if (b && b.signedOut) {
      lines.push('博士还没有登录CLSR哦')
    } else {
      lines.push('嗯……余额数据还没同步')
    }
    if (s) {
      var sp = s.spend
      if (sp) {
        var parts = ['今天花掉 ' + fmtMoney(sp.today, 'CNY')]
        if (Number(sp.turnAmount) > 0) parts.push('本轮消耗 ' + fmtMoney(sp.turnAmount, 'CNY'))
        lines.push(parts.join(' · '))
      }
      var peak = s.period === 'peak'
      var left = s.periodNextChangeAt ? Math.max(0, s.periodNextChangeAt - Date.now()) : null
      lines.push((peak ? '峰时' : '谷时') + (left !== null ? ' 距' + (peak ? '谷时' : '峰时') + hhmmss(left) : ''))
    }
    return lines
  }

  let movement
  let targetTop
  function placeBubble(centerX, top, below, scale, retained, stackChanged, moveDelay) {
    const nextTop = Math.round(top / scale) * scale
    const moved = nextTop < targetTop || (stackChanged && nextTop !== targetTop)
    targetTop = nextTop
    if (!retained) movement?.cancel()
    const before = retained && moved && bubbleEl.getBoundingClientRect()
    bubbleEl.style.zoom = String(scale)
    centerX /= scale
    top = Math.round(top / scale)
    // 尾巴不放在正中：气泡主体朝屏幕内侧展开，尾巴落在宽度的 32% / 68% 处
    var ratio = centerX < window.innerWidth / scale / 2 ? 0.32 : 0.68
    var left = Math.round(centerX - bubbleW * ratio)
    left = Math.min(Math.max(8, left), Math.max(8, window.innerWidth / scale - bubbleW - 6 - 8))
    bubbleEl.style.left = left + 'px'
    bubbleEl.style.top = top + 'px'
    // 弹出动画的轴心：在桌宠上方时用底边，翻到下方时用顶边
    bubbleEl.style.transformOrigin = below ? 'center top' : 'center bottom'
    // 尾巴仍然指向桌宠中心；气泡被夹到边缘时跟着偏移，但保证不贴边
    var tailCenter = Math.min(
      Math.max(TAIL_W / 2 + 8, centerX - left),
      Math.max(TAIL_W / 2 + 8, bubbleW - TAIL_W / 2 - 8),
    )
    drawBubbleFrame(tailCenter, below)
    if (before) {
      movement?.cancel()
      const after = bubbleEl.getBoundingClientRect()
      const dx = (before.left - after.left) / scale
      const dy = (before.top - after.top) / scale
      const ratio = before.width / after.width
      if (dx || dy || ratio !== 1) {
        // Leave the speech pop's transform origin alone during a vertical lift.
        const frames = [{ translate: dx + 'px ' + dy + 'px' }, { translate: '0px 0px' }]
        if (ratio !== 1) {
          Object.assign(frames[0], { scale: String(ratio), transformOrigin: '0 0' })
          Object.assign(frames[1], { scale: '1', transformOrigin: '0 0' })
        }
        movement = bubbleEl.animate(frames, {
          duration: dy > 0 ? 320 : 260, delay: moveDelay, fill: 'backwards',
          easing: dy > 0 ? 'cubic-bezier(.34,1.56,.64,1)' : 'cubic-bezier(.22,.8,.3,1)',
        })
      }
    }
  }

  function refreshBubble() {
    if (!pet.skeleton || !pet.pos) return
    ensureFont()
    ensureBubble()
    var lines = bubbleLines()
    if (!lines.length) { hideBubble(); return }
    // 1) 先按占位尾巴量出尺寸；2) 用真实尺寸判定上下/左右；3) 用正确尾巴重画再落位
    renderBubble(lines, 0, false)
    bubbleShown = true
    arrange()
    return true
  }

  function followBubble(duration = 0) {
    if (!bubbleShown || !bubbleEl || !pet.pos) return
    // During edge snapping, follow the rendered position throughout the CSS transition.
    bubbleFollowUntil = Math.max(bubbleFollowUntil, performance.now() + duration)
    if (bubbleFollowRaf) return
    bubbleFollowRaf = requestAnimationFrame(function follow(now) {
      bubbleFollowRaf = 0
      if (!bubbleShown || !bubbleEl || !pet.pos) return
      arrange()
      if (now < bubbleFollowUntil) bubbleFollowRaf = requestAnimationFrame(follow)
    })
  }

  // 气泡显隐动画：像从桌宠头顶"冒"出来（底部为轴心），带一点回弹
  var bubbleShown = false
  function popBubbleIn(wasVisible) {
    if (!bubbleEl) return
    bubbleEl.style.opacity = '1'
    try { bubbleEl.getAnimations().forEach(a => { if (!wasVisible || a !== movement) a.cancel() }) } catch (err) {}
    try {
      bubbleEl.animate([
        { opacity: 0, transform: 'scale(.62,.7) translateY(10px)' },
        { opacity: 1, transform: 'scale(1.06,1.03) translateY(-2px)', offset: 0.62 },
        { opacity: 1, transform: 'scale(.98,1.01) translateY(1px)', offset: 0.8 },
        { opacity: 1, transform: 'scale(1,1) translateY(0)' },
      ], { duration: 320, easing: 'cubic-bezier(.22,1.5,.36,1)', fill: 'forwards' })
    } catch (err) {}
  }

  function popBubbleOut() {
    if (!bubbleEl) return
    const current = getComputedStyle(bubbleEl)
    const start = { opacity: current.opacity, transform: current.transform }
    try {
      bubbleEl.getAnimations().forEach(a => { if (a !== movement) a.cancel() })
      bubbleEl.animate([
        start,
        { opacity: 0, transform: 'scale(.92,.94) translateY(4px)' },
      ], { duration: 180, easing: 'ease-in' })
    } catch (err) {}
    bubbleEl.style.opacity = '0'
  }

  function showInteraction() {
    if (Date.now() < bubbleEventUntil || (taskDialogueShown && bubbleMode !== 'interaction')) return
    showDialogue(deps.standalone ? 'standalone' : 'working', '', 0, 'interaction')
  }

  let taskDialogueShown = false
  function showDialogue(scene, eventText = '', eventMs = 0, mode = scene) {
    if (!settings.bubble || document.hidden || (!eventText && Date.now() < bubbleEventUntil)) return false
    if (taskDialogueShown && (mode === 'working' || mode === 'idle' || mode === 'startup')) return false
    const standalone = scene === 'standalone'
    const queue = standalone ? getStandaloneVoiceQueue(settings) : getVoiceQueues(settings)[scene]
    const queueMode = standalone ? settings.standaloneVoiceQueueMode : settings.voiceQueueMode
    const id = nextVoice(queueMode + ':' + scene, queue)
    if (!id) return false
    showBubble(eventText, eventMs, dialogue[id][1], mode)
    taskDialogueShown = true
    audio.playVoice(id, (duration) => {
      const visibleFor = Math.max(BUBBLE_HIDE_MS, eventMs, duration + 250)
      if (eventText) bubbleEventUntil = Date.now() + visibleFor
      scheduleHide(visibleFor)
    }).catch(() => {})
    return true
  }

  function showQuota() {
    if (!settings.bubble) return false
    showBubble(null, null, '', 'quota')
    return true
  }

  function showBubble(eventText, eventMs, clickedLine = '', mode = 'info') {
    if (!settings.bubble) return
    taskDialogueShown = false
    if (mode !== 'task') audio.stopVoice()
    ensureFont()
    var wasVisible = bubbleShown
    interactionText = clickedLine
    if (eventText) {
      bubbleEventText = eventText
      bubbleEventUntil = Date.now() + (eventMs || 3600)
      bubbleMode = 'event'
    } else {
      bubbleEventText = ''
      bubbleEventUntil = 0
      bubbleMode = mode
    }
    if (!refreshBubble()) return
    // 新内容才重新"弹"一次；只是刷新数字时不打断动画
    if (!wasVisible || eventText || clickedLine || mode === 'quota') popBubbleIn(wasVisible)
    else bubbleEl.style.opacity = '1'
    // ⚠️ 事件气泡到"文字过期"就收起，**不能**拖到 5.2s：
    //    否则过期后内容会回落成余额/花费，看起来像"思考中突然弹余额"。
    var hideIn = bubbleMode === 'event'
      ? Math.max(700, bubbleEventUntil - Date.now())
      : BUBBLE_HIDE_MS
    if (isProgress) return
    scheduleHide(hideIn)
    if (!bubbleTickTimer) {
      bubbleTickTimer = setInterval(function () {
        if (!bubbleShown) {
          clearInterval(bubbleTickTimer); bubbleTickTimer = 0
          return
        }
        // 事件文字已过期 → 直接收气泡（不显示常规内容）
        if (bubbleMode === 'event' && Date.now() > bubbleEventUntil) {
          hideBubble()
          return
        }
        refreshBubble()
      }, 1000)
    }
  }

  function scheduleHide(delay) {
    clearTimeout(bubbleHideTimer)
    bubbleHideTimer = setTimeout(hideBubble, delay)
  }

  function dispose() {
    hideBubble()
    if (bubbleHideTimer) { clearTimeout(bubbleHideTimer); bubbleHideTimer = 0 }
    if (bubbleTickTimer) { clearInterval(bubbleTickTimer); bubbleTickTimer = 0 }
    if (bubbleEl && bubbleEl.parentNode) bubbleEl.parentNode.removeChild(bubbleEl)
    bubbleEl = null
    bubbleTextEl = null
    bubbleTailEl = null
    bubbleSvg = null
    bubbleFrameKey = ''
  }

  ensureFont()
  return { height: () => bubbleH + 6, place: placeBubble, show: showBubble, showDialogue, showQuota: showQuota, showInteraction: showInteraction, refresh: refreshBubble, follow: followBubble, hide: hideBubble,
    hideDialogue: () => { if (bubbleMode !== 'quota') hideBubble() }, dispose: dispose, isShown: function () { return bubbleShown } }
}

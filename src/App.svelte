<script lang="ts" module>
  /** Both stores and the owned Steam list are refreshed at least this often while the app is open. */
  export const FULL_REFRESH_EVERY_MS = 6 * 60 * 60 * 1000
  /** Coming back to the window refreshes when the last full refresh is at least this old. */
  export const REFRESH_ON_RETURN_AFTER_MS = 60 * 60 * 1000

  /** Whether at least `minGapMs` passed since `lastMs`; never refreshed (`null`) is due. */
  export function dueForRefresh(lastMs: number | null, nowMs: number, minGapMs: number): boolean {
    return lastMs === null || nowMs - lastMs >= minGapMs
  }

  /** The mouse's Back (3) and Forward (4) buttons: the next open page and the page Forward would reopen, or null for no step. */
  export function navStep(button: number, open: string | null, last: string | null): { open: string | null; last: string | null } | null {
    if (button === 3 && open !== null) return { open: null, last: open }
    if (button === 4 && open === null && last !== null) return { open: last, last }
    return null
  }
</script>

<script lang="ts">
  import { onMount, tick } from 'svelte'
  import { SvelteSet } from 'svelte/reactivity'
  import { Tooltip } from 'bits-ui'
  import * as api from './lib/api'
  import {
    commands,
    type Action,
    type Card,
    type Collection,
    type Conflict,
    type CustomGame,
    type Featured,
    type Library,
    type Progress,
    type QueueView,
    type Section,
    type SettingsView,
    type Sort,
    type Store,
    type UpdateInfo,
  } from './lib/bindings'
  import Ambient from './lib/Ambient.svelte'
  import Toolbar from './lib/Toolbar.svelte'
  import Sidebar from './lib/Sidebar.svelte'
  import Continue from './lib/Continue.svelte'
  import Grid from './lib/Grid.svelte'
  import Detail from './lib/Detail.svelte'
  import Settings from './lib/Settings.svelte'
  import InstallPanel from './lib/InstallPanel.svelte'
  import GameMenu from './lib/GameMenu.svelte'
  import AddGame from './lib/AddGame.svelte'
  import NotesPopover, { installedNotes } from './lib/NotesPopover.svelte'
  import { filterName, matches, type Filter } from './lib/filters'
  import { fallbackView, RAIL_BELOW, viewCount, viewLists, withView, type Pop, type View } from './lib/sidebar'
  import { around, t } from './lib/i18n'
  import { setLanguage } from './lib/lang.svelte'

  let query = $state('')
  let store = $state<Store | null>(null)
  let sort = $state<Sort>('title')
  let installedOnly = $state(false)
  /** The Filters popover's extra filters, applied here to the loaded list. */
  let filters = $state<Filter[]>([])
  /** The sidebar's chosen row; never a filter. */
  let view = $state<View>(null)
  /** The view the loaded `lib` is for: the grid filters and groups against it, not a newer one still loading. */
  let libView = $state<View>(null)
  let pop = $state<Pop | null>(null)
  /** A popover is open; mouse Back/Forward are ignored meanwhile, as for Settings. */
  const popoverOpen = $derived(pop !== null)
  let collections = $state<Collection[]>([])

  let lib = $state<Library>({
    games: [],
    groups: [],
    total: 0,
    status: [],
    epic: null,
    epicAttention: false,
    steamAttention: false,
    epicNotice: false,
    gog: null,
    gogAttention: false,
    amazon: null,
    amazonAttention: false,
    gameJournalAttention: false,
    artwork: 0,
    stores: [],
    counts: { library: 0, favorites: 0, hidden: 0, playing: 0, backlog: 0, beaten: 0, dropped: 0 },
  })
  let featured = $state<Featured | null>(null)
  let version = $state(0)
  let running = $state<string | null>(null)
  let settingUp = $state(false)
  let setupPercent = $state<number | null>(null)
  let progress = $state<Record<string, Progress>>({})
  let queue = $state<QueueView>(api.emptyQueue)
  let open = $state<string | null>(null)
  /** The open game's art for the tint; undefined until it's known, so the library's tint stays meanwhile. */
  let tint = $state<string | null | undefined>(undefined)
  let error = $state<string | null>(null)
  let loggingIn = $state(false)
  let settings = $state<SettingsView | null>(null)
  let settingsOpen = $state(false)
  /** The Settings section to open at; null is the top. */
  let settingsSection = $state<string | null>(null)
  /** The Add a game dialog: 'new', or the added game being edited. */
  let adding = $state<'new' | ({ key: string } & CustomGame) | null>(null)
  let refreshing = $state(false)
  /** When the last full refresh finished (ms since epoch). */
  let refreshedAt = $state<number | null>(null)
  /** The saved library has been read; until then the window stays quiet instead of saying "loading". */
  let started = $state(false)
  /** The first screen of covers has settled; the sidebar's cover stacks wait for it. */
  let coversReady = $state(false)
  let benchSpeed = $state<number | null>(null)
  /** The benchmark waits for both stores, so it scrolls the whole library. */
  let ready = $state(false)
  /** A newer release, from the last check. */
  let update = $state<UpdateInfo | null>(null)
  /** A check answered this session. */
  let updateChecked = $state(false)
  let installing = $state(false)
  let installError = $state<string | null>(null)
  /** The version this start updated to, for the notice; null once dismissed. */
  let updatedTo = $state<string | null>(null)
  let updatedNotesOpen = $state(false)
  let updatedNotesButton = $state<HTMLButtonElement>()

  async function checkUpdate() {
    update = await commands.checkUpdate()
    updateChecked = true
  }

  /** The schedule's check: failures are logged in Rust and only show when Settings checks. */
  function quietCheck() {
    if (import.meta.env.DEV || benchSpeed !== null) return
    checkUpdate().catch(() => {})
  }

  /** On success the installer closes the app and starts the new version. */
  async function installUpdate() {
    installing = true
    installError = null
    try {
      await commands.installUpdate()
    } catch (e) {
      installError = api.message(e)
    } finally {
      installing = false
    }
  }

  let loads = 0
  async function load() {
    const n = ++loads
    const asked = view
    // Rust needs the view: Hidden brings hidden games back, and it decides whether favorites go on top.
    const got = await api.library(query, store, installedOnly, sort, viewLists(asked))
    // Only the newest request publishes, so a late answer for an earlier view or search can't replace it.
    if (n !== loads) return
    lib = got
    libView = asked
    api.setArtwork(got.artwork)
    version++
    // A store the toolbar no longer offers (logged out, or the only one left) stops filtering; so does Has.
    const multi = lib.stores.length > 1
    if (store && (!multi || !lib.stores.includes(store))) store = null
    if (!multi && filters.includes('bothStores')) filters = filters.filter((f) => f !== 'bothStores')
  }

  /** Library, the last-played game and the collections together, so the banner and the tint arrive with the grid.
   * An open Settings is re-read too: scans, logins and tool installs change what its account cards say. */
  async function reload(withSettings = settingsOpen) {
    const [, f, c] = await Promise.all([load(), api.featured(), commands.collections().catch(() => collections), withSettings && loadSettings()])
    featured = f
    collections = c
    view = fallbackView(view, lib.counts, c)
  }

  /** The heart fills at once; the reload after moves the game into or out of Favorites. */
  async function setFavorite(key: string, on: boolean) {
    const game = lib.games.find((g) => g.key === key)
    if (game) game.favorite = on
    try {
      await commands.setFavorite(key, on)
    } catch (e) {
      if (game) game.favorite = !on
      error = api.message(e)
    }
    await reload()
  }

  /** The game menu a card's right-click opened, at the pointer; bits-ui returns focus to what had it. */
  let cardMenu = $state<{ game: Card; x: number; y: number } | null>(null)
  // Kept after close: a pick's handler runs once bits-ui has closed the menu and still reads the game.
  let cardMenuOpen = $state(false)
  function openCardMenu(game: Card, x: number, y: number) {
    cardMenu = { game, x, y }
    cardMenuOpen = true
  }

  $effect(() => {
    void [query, store, sort, installedOnly, filters, view]
    load()
  })

  /** The sort as saved; null until the saved one is restored at start. */
  let savedSort: Sort | null = null
  $effect(() => {
    const now = sort
    if (savedSort === null) return
    if (now !== savedSort) commands.updateSetting('library_sort', now).catch((e) => console.error('saving the library sort', e))
    savedSort = now
  })

  /** The Epic, GOG or Amazon copy whose install panel is open, and the cover it opens beside. */
  let confirming = $state<{ game: { key: string; title: string }; anchor: DOMRect } | null>(null)

  /** `key` is the card's chosen copy. Steam installs in its own dialog; the other stores' copies ask in the install panel. */
  function install(key: string, anchor: DOMRect) {
    const title = lib.games.find((g) => g.chosen === key)?.title ?? ''
    if (/^(epic|gog|amazon)-/.test(key)) confirming = { game: { key, title }, anchor }
    else act('install', key)
  }

  /** A Play from a card that stopped at a cloud save conflict; the game page asks, in its hero. */
  let saveConflict = $state<{ key: string; conflict: Conflict } | null>(null)

  /** Copies whose Play command hasn't returned yet: their Play shows Launching… and takes no second click. */
  const launching = new SvelteSet<string>()

  async function act(action: Action, key: string, options: api.ActOptions = {}) {
    if (action === 'play') {
      if (launching.has(key)) return
      launching.add(key)
    }
    try {
      const conflict = await api.act(action, key, options)
      if (conflict) {
        saveConflict = { key, conflict }
        openGame(lib.games.find((g) => g.copyKeys.includes(key))?.key ?? key)
      }
    } catch (e) {
      error = api.message(e)
    }
    launching.delete(key)
    await reload()
  }

  /** Legendary's install from the empty Epic library: null when idle, else its percent once known. */
  let legendaryJob = $state<{ percent: number | null } | null>(null)

  async function installLegendary() {
    legendaryJob = { percent: null }
    try {
      await api.installTool('legendary', (percent) => (legendaryJob = { percent }))
    } catch (e) {
      error = api.message(e)
    }
    legendaryJob = null
    await reload()
  }

  function clearSearchAndFilters() {
    query = ''
    store = null
    installedOnly = false
    filters = []
  }

  async function logIn() {
    loggingIn = true
    try {
      await commands.epicLogIn()
      error = null
    } catch (e) {
      error = t('app.epicLoginError', { error: api.message(e) })
    }
    loggingIn = false
    await reload()
  }

  async function loadSettings() {
    try {
      settings = await commands.settingsView()
      setLanguage(settings.uiLanguage)
    } catch (e) {
      error = t('app.settingsError', { error: api.message(e) })
    }
  }

  async function openSettings(section: string | null = null) {
    // Opens on the last read at once; the fresh one (the Epic state and cache size change while the panel
    // is closed) lands a moment later. Only the first open, before start's read, waits.
    const fresh = loadSettings()
    if (!settings) await fresh
    settingsSection = section
    settingsOpen = settings !== null
  }

  /** Adds a game, or edits the added game `key`. */
  async function openAddGame(key?: string) {
    if (!key) {
      adding = 'new'
      return
    }
    try {
      const found = await commands.customGame(key)
      if (found) adding = { key, ...found }
    } catch (e) {
      error = api.message(e)
    }
  }

  /** After a setting changed: the panel, the tint and the banner follow, and a logout changes the library. */
  const settingsChanged = () => reload(true)

  async function refreshNow() {
    refreshing = true
    try {
      await commands.refresh(true, true)
      refreshedAt = Date.now()
    } finally {
      refreshing = false
    }
    await settingsChanged()
  }

  /** The quiet full refresh: no status text, failures only show as the Settings dot. A running refresh wins. */
  async function backgroundRefresh() {
    if (refreshing) return
    refreshing = true
    try {
      await commands.refresh(true, true)
      refreshedAt = Date.now()
      await reload()
    } catch (e) {
      console.error('background refresh', e)
    } finally {
      refreshing = false
    }
  }

  function returned() {
    if (document.visibilityState === 'visible' && dueForRefresh(refreshedAt, Date.now(), REFRESH_ON_RETURN_AFTER_MS)) {
      backgroundRefresh()
    }
  }

  function dismissNotice() {
    lib.epicNotice = false
    commands.dismissEpicNotice()
  }

  /** Waits, at most 300 ms, for the covers of the cards on screen at start, so the window opens on a filled grid. */
  async function firstCovers() {
    // The grid's card pitch (180 px card + 16 px gap, rows 286 px); measured from the window, since the
    // hidden window may not lay out yet. A few extra covers are harmless.
    const cols = Math.max(1, Math.floor((window.innerWidth - (window.innerWidth < RAIL_BELOW ? 64 : 224) - 16) / 196))
    const rows = Math.ceil(window.innerHeight / 286)
    const covers = lib.games.slice(0, cols * rows).map((g, i) => api.cover(g.key, i))
    await Promise.race([Promise.allSettled(covers), new Promise((done) => setTimeout(done, 300))])
  }

  onMount(() => {
    // Saved library first, then a quiet rescan: Steam is quick, Legendary can take a while.
    ;(async () => {
      benchSpeed = await commands.benchSpeed()
      const saved = await commands.loadCache().catch((e) => console.error('library cache', e))
      if (saved) {
        setLanguage(saved.uiLanguage)
        sort = saved.sort
        updatedTo = saved.updatedTo
      }
      savedSort = sort
      await reload()
      started = true
      await firstCovers()
      coversReady = true
      commands.ready()
      loadSettings()
      // Holds the flag so a focus event during startup doesn't start a second full refresh.
      refreshing = true
      try {
        await commands.refresh(true, false)
        refreshedAt = Date.now()
      } finally {
        refreshing = false
      }
      await reload()
      ready = true
      quietCheck()
    })()

    const poller = setInterval(async () => {
      const p = await commands.poll()
      running = p.running
      settingUp = p.settingUp
      setupPercent = p.setupPercent
      progress = p.progress
      queue = p.queue
      if (p.failed) error = api.message(p.failed)
      if (p.changed) await reload()
    }, 2000)
    // Steam installs and uninstalls finish in Steam's own dialogs; pick them up.
    const steam = setInterval(async () => {
      if (await commands.refresh(false, false)) await reload()
    }, 60_000)
    const full = setInterval(backgroundRefresh, FULL_REFRESH_EVERY_MS)
    const updates = setInterval(quietCheck, FULL_REFRESH_EVERY_MS)
    document.addEventListener('visibilitychange', returned)
    window.addEventListener('focus', returned)
    return () => {
      clearInterval(poller)
      clearInterval(steam)
      clearInterval(full)
      clearInterval(updates)
      document.removeEventListener('visibilitychange', returned)
      window.removeEventListener('focus', returned)
    }
  })

  /** What opened the game page (a card or the banner), so Back can return focus there. */
  let opener: HTMLElement | null = null

  function openGame(key: string) {
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
    open = key
  }

  /** The last page closed this session, for the Forward button. */
  let lastClosed: string | null = null

  /** `restore` false leaves focus where it is (a sidebar row was chosen). */
  async function closeGame(restore = true) {
    if (open) lastClosed = open
    open = null
    saveConflict = null
    tint = undefined
    const back = restore ? opener : null
    opener = null
    // The library is visible again only after the update; a recycled-away card is gone (isConnected).
    await tick()
    if (back?.isConnected) back.focus({ preventScroll: true })
  }

  async function mouseNav(e: MouseEvent) {
    if (e.button !== 3 && e.button !== 4) return
    e.preventDefault()
    // mouseup and auxclick both arrive for one press; only mouseup acts. Settings (and the Steam log in
    // inside it) is modal: the page behind it stays put and focus stays in the dialog.
    if (e.type !== 'mouseup' || settingsOpen || popoverOpen || adding) return
    // Nor under any other open menu or popover (the ⋯ menu, Play with, the install panel, notes).
    if (document.querySelector('[data-dropdown-menu-content],[data-popover-content],[data-combobox-content],[data-install-panel]')) return
    const step = navStep(e.button, open, lastClosed)
    if (!step) return
    if (step.open === null) {
      closeGame()
      return
    }
    // Reopens even when a filter hides the game now; a game gone from the library is forgotten.
    const key = step.open
    const still = await commands.game(key).catch(() => null)
    if (!still) lastClosed = null
    else if (open === null && !settingsOpen) openGame(key)
  }

  // Worked out when the list, the filters or (with "Downloading" on) the progress change; never per frame.
  // Filtering keeps each group's cards together and drops groups left empty.
  const grid = $derived.by((): { games: Library['games']; sections: Section[] | null } => {
    const sections = lib.groups.length ? lib.groups : null
    const on = withView(filters, libView)
    if (on.length === 0) return { games: lib.games, sections }
    const p = on.includes('downloading') ? progress : {}
    const keep = (g: Library['games'][number]) => matches(g, on, p)
    if (!sections) return { games: lib.games.filter(keep), sections }
    const games: Library['games'] = []
    const kept: Section[] = []
    let at = 0
    for (const s of sections) {
      const before = games.length
      for (const g of lib.games.slice(at, at + s.count)) if (keep(g)) games.push(g)
      at += s.count
      if (games.length > before) kept.push({ group: s.group, count: games.length - before })
    }
    // No favorite left: under Title the rest is one list again.
    return { games, sections: kept.length === 1 && kept[0].group === 'allGames' ? null : kept }
  })
  const shown = $derived(grid.games)
  /** The hours every card's badge shows while sorting by them: how long to beat or playtime. */
  const stat = $derived(sort === 'longestToBeat' || sort === 'shortestToBeat' ? 'ttb' : sort === 'mostPlayed' ? 'playtime' : null)

  /** Queue changes answer with the queue as it is now, so it shows before the next poll. Resolves to whether it worked. */
  async function changeQueue(f: () => Promise<QueueView>) {
    try {
      queue = await f()
      return true
    } catch (e) {
      error = api.message(e)
      return false
    }
  }
  const cancelDownload = (key: string) => changeQueue(() => commands.cancelInstall(key))
  const resumeDownloads = () => changeQueue(commands.resumeDownloads)

  /** A store or Game Journal needs the owner: the dot on the Settings row and on Settings' Accounts. */
  const attention = $derived(lib.epicAttention || lib.steamAttention || lib.gogAttention || lib.amazonAttention || lib.gameJournalAttention)
  const ambientHero = $derived(open !== null && tint !== undefined ? tint : (featured?.hero ?? null))
  const showContinue = $derived(libView === null && featured !== null && query === '' && (settings?.showBanner ?? true))
  const BANNER_H = 180
  const LABEL_H = 18
  // Grouped, each group has its own label row in the grid instead of the one "Library" label.
  const headerHeight = $derived((showContinue ? BANNER_H + 24 : 0) + (grid.sections ? 0 : LABEL_H))
  /** The Epic filter with no Epic games at all: say why and offer the fix. */
  const epicEmpty = $derived(store === 'epic' && query === '' && !installedOnly && lib.games.length === 0)
  /** Store, Installed or a Filters filter is on. */
  const filtered = $derived(store !== null || installedOnly || filters.length > 0)
  /** A finished scan found nothing: Rust's lone "no games found" status. */
  const noGames = $derived(lib.total === 0 && lib.status.length === 1 && lib.status[0].code === 'noGamesFound')
  /** The view's own size, before search and filters. */
  const viewTotal = $derived(viewCount(libView, lib.counts, collections))
</script>

<svelte:window onmouseup={mouseNav} onauxclick={mouseNav} />

<Tooltip.Provider delayDuration={500} skipDelayDuration={300}>
  <Ambient hero={ambientHero} enabled={settings?.ambient ?? true} />

  <!-- Screen readers and focus skip the app behind a dialog. The dialogs below are portalled to body; main
       comes before them, so Svelte lifts inert before a closing dialog hands focus back to its opener in here. -->
  <main inert={settingsOpen || adding !== null}>
    <Sidebar
      bind:view
      bind:pop
      counts={lib.counts}
      {collections}
      modal={settingsOpen || adding !== null}
      {attention}
      {progress}
      {queue}
      games={lib.games}
      {coversReady}
      oncancel={cancelDownload}
      onpause={() => changeQueue(commands.pauseDownloads)}
      onresume={resumeDownloads}
      onmove={(key, up) => changeQueue(() => commands.moveDownload(key, up))}
      onsettings={() => openSettings()}
      onchanged={reload}
      onnavigate={() => open && closeGame(false)}
    />

    <div class="pane">
      <Toolbar
        bind:query
        bind:store
        bind:installedOnly
        bind:filters
        bind:sort
        bind:pop
        storesInUse={lib.stores}
        modal={settingsOpen || adding !== null}
        onadd={() => openAddGame()}
        {update}
        appVersion={settings?.appVersion ?? ''}
        running={running !== null}
        {installing}
        {installError}
        oninstall={installUpdate}
      />

      {#if updatedTo}
        {@const notes = installedNotes(updatedTo)}
        {@const [before, after] = around('app.updatedTo', 'version')}
        <div class="notice" role="status">
          <span>{before}<b>{updatedTo}</b>{after}</span>
          {#if notes}
            <button class="glass" bind:this={updatedNotesButton} onclick={() => (updatedNotesOpen = !updatedNotesOpen)}>{t('app.whatsNew')}</button>
            <NotesPopover version={updatedTo} {notes} bind:open={updatedNotesOpen} anchor={updatedNotesButton} />
          {/if}
          <button class="close" onclick={() => (updatedTo = null)} aria-label={t('common.dismiss')}>✕</button>
        </div>
      {/if}
      {#if lib.epicNotice}
        <div class="notice" role="status">
          <span>{t('app.epicLoggedOut')}</span>
          <button class="glass" onclick={() => openSettings()}>{t('toolbar.settings')}</button>
          <button class="close" onclick={dismissNotice} aria-label={t('common.dismiss')}>✕</button>
        </div>
      {/if}
      {#if error}
        <div class="notice error" role="alert">
          <span>{error}</span>
          <button class="close" onclick={() => (error = null)} aria-label={t('common.dismiss')}>✕</button>
        </div>
      {/if}

      {#if confirming}
        <!-- A fresh popup per game, so a late size never lands on another game. -->
        {#key confirming.game.key}
          <InstallPanel
            game={confirming.game}
            anchor={confirming.anchor}
            oncancel={() => (confirming = null)}
            onconfirm={(choice) => {
              const { key } = confirming!.game
              confirming = null
              act('install', key, { choice })
            }}
          />
        {/key}
      {/if}

      <div class="content">
        <!-- Hidden, not unmounted, under the game page: the grid keeps its scroll position. -->
        <div class="library" class:away={open !== null}>
          {#if shown.length > 0}
            <Grid
              games={shown}
              sections={grid.sections}
              {stat}
              resetKey={`${query}|${store}|${sort}|${installedOnly}|${filters.join()}|${libView}`}
              {running}
              {launching}
              {settingUp}
              {setupPercent}
              {progress}
              {queue}
              onopen={openGame}
              onplay={(key) => act('play', key)}
              oninstall={install}
              oncancel={cancelDownload}
              onresume={resumeDownloads}
              onfavorite={setFavorite}
              onmenu={openCardMenu}
              benchSpeed={ready ? benchSpeed : null}
              {headerHeight}
            >
              {#snippet header()}
                {#if showContinue && featured}
                  <div style="height: {BANNER_H}px; margin-bottom: 24px">
                    <Continue
                      {featured}
                      running={running !== null && featured.copyKeys.includes(running)}
                      launching={launching.has(featured.chosen)}
                      {settingUp}
                      {setupPercent}
                      onplay={(key) => act('play', key)}
                      onopen={openGame}
                    />
                  </div>
                {/if}
                {#if !grid.sections}
                  <h2 class="label">
                    {query || filtered ? t('app.results') : libView ? filterName(libView, collections) : t('app.library')}
                    <span>{shown.length}</span>
                  </h2>
                {/if}
              {/snippet}
            </Grid>
          {:else if epicEmpty && lib.epic === 'noTool'}
            <div class="empty">
              <p>{t('app.noLegendary')}</p>
              <small>{t('app.noLegendaryHint')}</small>
              <div class="actions">
                <button class="pill" disabled={legendaryJob !== null} aria-live="polite" onclick={installLegendary}>
                  {#if legendaryJob === null}{t('settings.installTool', { tool: 'Legendary' })}
                  {:else if legendaryJob.percent === null}{t('settings.job.install')}
                  {:else}{t('settings.job.installPercent', { percent: legendaryJob.percent })}{/if}
                </button>
              </div>
            </div>
          {:else if epicEmpty && lib.epic === 'loggedOut'}
            <div class="empty">
              <p>{t('app.epicLoggedOutEmpty')}</p>
              <button class="pill" disabled={loggingIn} onclick={logIn}>{loggingIn ? t('common.loggingIn') : t('app.logInEpic')}</button>
            </div>
          {:else if epicEmpty && lib.epic === 'unreachable'}
            <div class="empty">
              <p>{t('app.epicUnreachable')}</p>
              <small>{t('app.epicUnreachableHint')}</small>
            </div>
          {:else if started && lib.counts.library + lib.counts.hidden > 0 && !query && !filtered && viewTotal === 0}
            <!-- reload() publishes before it leaves a vanished view; render nothing until the fallback lands. -->
            {#if fallbackView(libView, lib.counts, collections) === libView}
              <div class="empty">
                <p>
                  {libView === null
                    ? t('sidebar.allHidden')
                    : libView === 'favorites'
                      ? t('sidebar.emptyFavorites')
                      : libView === 'hidden'
                        ? t('sidebar.emptyHidden')
                        : libView === 'status-backlog'
                          ? t('sidebar.emptyBacklog')
                          : t('sidebar.emptyCollection', { name: filterName(libView, collections) })}
                </p>
              </div>
            {/if}
          {:else if started && lib.counts.library + lib.counts.hidden > 0}
            <div class="empty">
              <p>{t('app.noMatch')}</p>
              <small>{query && filtered ? t('app.noMatchQueryFilters', { query }) : query ? t('app.noMatchQuery', { query }) : t('app.noMatchFilters')}</small>
              <div class="actions">
                <button class="glass" onclick={clearSearchAndFilters}>
                  {query && filtered ? t('app.clearAll') : query ? t('app.clearSearch') : t('app.clearFilters')}
                </button>
              </div>
            </div>
          {:else if started && noGames}
            <div class="empty">
              <p>{t('app.noGames')}</p>
              <small>{t('app.noGamesHint')}</small>
              <div class="actions">
                <button class="pill" onclick={() => openSettings('accounts')}>{t('app.openSettings')}</button>
                <button class="glass" onclick={() => openAddGame()}>{t('toolbar.addGame')}</button>
              </div>
            </div>
          {:else if started}
            <div class="empty">
              <p>{lib.status.map(api.message).join('\n')}</p>
            </div>
          {/if}
        </div>
        {#if open}
          <Detail
            gameKey={open}
            runningKey={running}
            {settingUp}
            {setupPercent}
            progressByKey={progress}
            {queue}
            oncancel={cancelDownload}
            onresume={resumeDownloads}
            {version}
            onback={() => closeGame()}
            onerror={(m) => (error = m)}
            onchanged={reload}
            ontint={(url) => (tint = url)}
            onedit={openAddGame}
            conflict={saveConflict}
            {settingsOpen}
          />
        {/if}
      </div>
    </div>
  </main>

  {#if cardMenu}
    {#key cardMenu}
      <GameMenu
        game={cardMenu.game}
        at={cardMenu}
        bind:open={cardMenuOpen}
        label={cardMenu.game.title}
        onchanged={reload}
        onerror={(m) => (error = m)}
        onedit={openAddGame}
      />
    {/key}
  {/if}

  {#if adding}
    {#key adding}
      <AddGame
        edit={adding === 'new' ? null : adding}
        onclose={() => (adding = null)}
        onsaved={reload}
        onsettings={() => {
          adding = null
          openSettings('gamedata')
        }}
      />
    {/key}
  {/if}

  {#if settingsOpen && settings}
    <Settings
      bind:view={() => settings!, (v) => (settings = v)}
      section={settingsSection}
      {attention}
      {refreshedAt}
      {refreshing}
      {loggingIn}
      {update}
      {updateChecked}
      {installing}
      {installError}
      oncheck={checkUpdate}
      oninstall={installUpdate}
      onclose={() => (settingsOpen = false)}
      onchange={settingsChanged}
      onrefresh={refreshNow}
      onlogin={logIn}
    />
  {/if}
</Tooltip.Provider>

<style>
  main {
    position: relative;
    z-index: 1;
    height: 100%;
    display: flex;
  }

  .pane {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .notice {
    display: flex;
    align-items: center;
    gap: 12px;
    margin: 0 24px 12px;
    padding: 8px 8px 8px 16px;
    min-height: 44px;
    border-radius: 12px;
    background: var(--glass-strong);
    border: 1px solid var(--glass-line);
    color: var(--text);
  }

  .notice > span:first-child {
    flex: 1;
  }

  .notice b {
    font-weight: 600;
  }

  .notice.error {
    border-color: rgb(239 68 68 / 0.35);
    color: var(--error-text);
  }

  .close {
    width: 28px;
    height: 28px;
    padding: 0;
    background: transparent;
    color: var(--text-2);
  }

  .content {
    position: relative;
    flex: 1;
    min-height: 0;
  }

  .library {
    display: contents;
  }

  .library.away {
    visibility: hidden;
  }

  .label {
    display: flex;
    align-items: baseline;
    gap: 8px;
    height: 18px;
    margin: 0;
    font-size: 12px;
    font-weight: 600;
    line-height: 18px;
    text-transform: uppercase;
    letter-spacing: 0.08em;
    color: var(--text-2);
  }

  .label span {
    color: var(--text-3);
    font-variant-numeric: tabular-nums;
  }

  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 14px;
    height: 100%;
    padding: 24px;
    text-align: center;
    color: var(--text-2);
  }

  .empty p {
    margin: 0;
    font-size: 16px;
    white-space: pre-line;
  }

  .empty small {
    color: var(--text-3);
  }

  .empty .actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 8px;
  }

  /* The glass second action matches the white pill beside it (its 1px border makes up the padding). */
  .empty .actions .glass {
    padding: 8px 20px;
    border-radius: 999px;
  }
</style>

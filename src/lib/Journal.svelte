<script lang="ts">
  import { tick } from 'svelte'
  import * as api from './api'
  import { commands, type JournalEntry, type JournalView, type KeepSide, type Review, type SpoilerLevel, type Theirs } from './bindings'
  import ActionMenu from './ActionMenu.svelte'
  import { composerMeta, dayLabel, editedLabel, entryMeta, hoursMinutes, localDay } from './format'
  import { t } from './i18n'

  let {
    gameKey,
    view,
    failed = null,
    onview,
  }: {
    gameKey: string
    /** The tab's data; undefined while it loads. */
    view: JournalView | undefined
    /** Why the tab's data could not be read. */
    failed?: string | null
    onview: (v: JournalView) => void
  } = $props()

  /** What a form shows: the text and two toggles. Rust keeps every field it doesn't show (`journal::entry_fields`). */
  type EntryDraft = { body: string; spoilers: boolean; private: boolean }
  type ReviewDraft = { id: string | null; seen: number | null; body: string; spoilers: boolean; published: boolean }

  const blank = (): EntryDraft => ({ body: '', spoilers: false, private: true })
  /** The composer for a new entry, always open. */
  let compose = $state<EntryDraft>(blank())
  let composeAsk = $state(false)
  /** The entry being edited in its place, as the tab showed it (`seen`). */
  let editing = $state<(EntryDraft & { id: string; seen: number }) | null>(null)
  let editStart = ''
  let editAsk = $state(false)
  let entryError = $state<string | null>(null)
  let review = $state<ReviewDraft | null>(null)
  let reviewStart = ''
  let reviewAsk = $state(false)
  let reviewError = $state<string | null>(null)
  let busy = $state(false)
  /** The entry or review whose delete is being asked, by id. */
  let confirming = $state<string | null>(null)
  let menuOpen = $state<Record<string, boolean>>({})
  let shown = $state<Record<string, boolean>>({})
  let root = $state<HTMLElement>()

  // Another game: drop what was being written for the last one.
  $effect(() => {
    void gameKey
    compose = blank()
    editing = review = null
    entryError = reviewError = confirming = null
    composeAsk = editAsk = reviewAsk = false
    shown = {}
  })

  // The item being edited is gone (deleted on Game Journal, or another account's): its text stays, as a new one.
  $effect(() => {
    if (!view) return
    if (editing && !view.entries.some((e) => e.id === editing!.id)) {
      const text = editing.body
      compose.body = compose.body.trim() ? `${compose.body}\n\n${text}` : text
      editing = null
    }
    if (review?.id && view.review?.id !== review.id) review = { ...review, id: null, seen: null }
  })

  async function focus(selector: string) {
    await tick()
    root?.querySelector<HTMLElement>(selector)?.focus()
  }

  function editEntry(e: JournalEntry) {
    confirming = null
    editing = { id: e.id, seen: e.version, body: e.body, spoilers: e.spoilerLevel !== 'none', private: e.visibility === 'private' }
    editStart = JSON.stringify(editing)
    editAsk = false
    entryError = null
    focus('#edit-body')
  }

  function openReview(r: Review | null) {
    confirming = null
    review = r
      ? { id: r.id, seen: r.version, body: r.body, spoilers: r.containsSpoilers, published: r.status === 'published' }
      : { id: null, seen: null, body: '', spoilers: false, published: false }
    reviewStart = JSON.stringify(review)
    reviewAsk = false
    reviewError = null
    focus('#review-body')
  }

  function closeEdit() {
    const id = editing?.id
    editing = null
    editAsk = false
    focus(`[data-more="${id}"]`)
  }

  function closeReview() {
    const id = review?.id
    review = null
    reviewAsk = false
    focus(id ? `[data-more="${id}"]` : '#review-write')
  }

  /** Runs a change of item `id` (null for a new one); a refusal because it changed meanwhile shows its new version. */
  async function run(which: 'entry' | 'review', id: string | null, call: () => Promise<JournalView>, after: () => void = () => {}) {
    if (busy) return
    busy = true
    try {
      onview(await call())
      if (which === 'entry') entryError = null
      else reviewError = null
      after()
    } catch (e) {
      if (which === 'entry') entryError = api.message(e)
      else reviewError = api.message(e)
      const code = (e as { code?: string } | null)?.code
      const moved = ['editedMeanwhile', 'changedBeforeDelete', 'journalEntryGone', 'reviewGone']
      if (id && code && moved.includes(code)) await reread(which, id)
    } finally {
      busy = false
    }
  }

  /** Game Journal changed item `id` meanwhile: show its version, and let only its own open editor build on it. */
  async function reread(which: 'entry' | 'review', id: string) {
    try {
      const v = await commands.journal(gameKey)
      onview(v)
      const fresh = which === 'entry' ? v.entries.find((x) => x.id === id) : v.review?.id === id ? v.review : undefined
      const draft = which === 'entry' ? editing : review
      if (fresh && draft?.id === id) draft.seen = fresh.version
      // A delete question asked about the old version; the owner confirms again against the new one.
      if (confirming === id) confirming = null
    } catch {
      // The error shown already says what happened.
    }
  }

  function saveNew() {
    const d = compose
    run(
      'entry',
      null,
      () => commands.saveJournalEntry(gameKey, null, null, { ...d, playedAt: localDay(Date.now()), durationMinutes: view?.sessionMinutes ?? null }),
      () => {
        compose = blank()
        composeAsk = false
        focus('#compose-body')
      },
    )
  }

  function saveEdit() {
    const d = editing
    if (!d) return
    run(
      'entry',
      d.id,
      () => commands.saveJournalEntry(gameKey, d.id, d.seen, { body: d.body, spoilers: d.spoilers, private: d.private, playedAt: null, durationMinutes: null }),
      closeEdit,
    )
  }

  function saveReview() {
    const d = review
    if (!d) return
    run('review', d.id, () => commands.saveReview(gameKey, d.id, d.seen, { body: d.body, spoilers: d.spoilers, published: d.published }), closeReview)
  }

  /** The version of the item whose delete is being asked, as it was when the question opened. */
  let confirmingVersion = -1

  function askDelete(id: string) {
    const item = view?.entries.find((e) => e.id === id) ?? (view?.review?.id === id ? view.review : undefined)
    confirming = id
    confirmingVersion = item?.version ?? -1
    focus('.confirm .keep')
  }

  function confirmDelete(which: 'entry' | 'review', id: string) {
    const seen = confirmingVersion
    run(
      which,
      id,
      () => (which === 'entry' ? commands.deleteJournalEntry(gameKey, id, seen) : commands.deleteReview(gameKey, id, seen)),
      () => {
        confirming = null
        focus(which === 'entry' ? '#compose-body' : '#review-write')
      },
    )
  }

  function cancelDelete(id: string) {
    confirming = null
    focus(`[data-more="${id}"]`)
  }

  type Form = 'compose' | 'edit' | 'review'

  /** Ctrl+Enter saves; Escape leaves at once when nothing changed, else asks first. */
  function keys(e: KeyboardEvent, form: Form, save: () => void) {
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault()
      save()
    } else if (e.key === 'Escape') {
      e.preventDefault()
      leave(form)
    }
  }

  function leave(form: Form) {
    if (form === 'compose') {
      if (JSON.stringify(compose) === JSON.stringify(blank())) return
      composeAsk = true
    } else if (form === 'edit') {
      if (JSON.stringify(editing) === editStart) return closeEdit()
      editAsk = true
    } else {
      if (JSON.stringify(review) === reviewStart) return closeReview()
      reviewAsk = true
    }
    focus(`#${form}-keep`)
  }

  function discard(form: Form) {
    if (form === 'compose') {
      compose = blank()
      composeAsk = false
      focus('#compose-body')
    } else if (form === 'edit') closeEdit()
    else closeReview()
  }

  function keep(form: Form) {
    if (form === 'compose') composeAsk = false
    else if (form === 'edit') editAsk = false
    else reviewAsk = false
    focus(`#${form}-body`)
  }

  const visLabel = (v: JournalEntry['visibility']) => t(`journal.visibility.${v}`)

  /** The synced fields besides title and text that differ between the two sides, one short line for each. */
  function differences(item: JournalEntry | Review, theirs: Theirs): [string, string] {
    const pairs: [string, string][] = []
    const add = (same: boolean, mine: string, other: string) => {
      if (!same) pairs.push([mine, other])
    }
    const spoilerLevel = (l: SpoilerLevel | null) => `${t('journal.spoilers')}: ${t(`journal.spoiler.${l ?? 'none'}`)}`
    if ('playedAt' in item) {
      const day = (d: number | null) => (d === null ? t('journal.noDay') : dayLabel(d))
      const time = (m: number | null) => (m === null ? t('journal.noTime') : hoursMinutes(m))
      add(item.playedAt === theirs.playedAt, day(item.playedAt), day(theirs.playedAt))
      add(item.durationMinutes === theirs.durationMinutes, time(item.durationMinutes), time(theirs.durationMinutes))
      add(item.mood === theirs.mood, item.mood ?? t('journal.noMood'), theirs.mood ?? t('journal.noMood'))
      add(item.spoilerLevel === theirs.spoilerLevel, spoilerLevel(item.spoilerLevel), spoilerLevel(theirs.spoilerLevel))
    } else {
      add(item.status === theirs.status, t(`review.${item.status}`), t(`review.${theirs.status ?? 'draft'}`))
      const spoilers = (on: boolean | null) => t(on ? 'review.containsSpoilers' : 'review.noSpoilers')
      add(item.containsSpoilers === theirs.containsSpoilers, spoilers(item.containsSpoilers), spoilers(theirs.containsSpoilers))
    }
    add(item.visibility === theirs.visibility, visLabel(item.visibility), visLabel(theirs.visibility))
    return [pairs.map((p) => p[0]).join(' · '), pairs.map((p) => p[1]).join(' · ')]
  }

  function keepVersion(which: 'entry' | 'review', item: JournalEntry | Review, keep: KeepSide) {
    run(
      which,
      item.id,
      () => commands.keepVersion(gameKey, item.id, which === 'review', keep, item.conflict?.revision ?? null),
      () => focus(which === 'entry' ? '#compose-body' : 'section[aria-labelledby="review-heading"] .dots, #review-write'),
    )
  }
</script>

<!-- Changed on this PC and on Game Journal: both versions side by side until the owner keeps one. -->
{#snippet conflict(which: 'entry' | 'review', item: JournalEntry | Review)}
  {@const c = item.conflict!}
  {@const mineNewer = c.editedAt !== null && item.editedAt > c.editedAt}
  {@const theirsNewer = c.editedAt !== null && c.editedAt > item.editedAt}
  {@const diff = !item.deleted && c.theirs ? differences(item, c.theirs) : ['', '']}
  <div class="clash" role="group" aria-labelledby="clash-{item.id}">
    <p class="clash-line" id="clash-{item.id}">{t('journal.conflict')}</p>
    <div class="sides">
      <div class="side">
        <p class="side-head">
          <span class="side-name">{t('journal.thisPc')}</span>
          <span>{t(item.deleted ? 'journal.deletedAt' : 'journal.editedAt', { when: editedLabel(item.editedAt) })}</span>
          {#if mineNewer}<span class="newer">{t('journal.newer')}</span>{/if}
        </p>
        {#if item.deleted}
          <p class="text gone">{t('journal.deleted')}</p>
        {:else}
          {#if diff[0]}<p class="diff">{diff[0]}</p>{/if}
          {#if item.title}<h3>{item.title}</h3>{/if}
          <p class="text">{item.body}</p>
        {/if}
      </div>
      <div class="side">
        <p class="side-head">
          <span class="side-name">{t('journal.gameJournal')}</span>
          {#if c.editedAt !== null}<span>{t(c.theirs ? 'journal.editedAt' : 'journal.deletedAt', { when: editedLabel(c.editedAt) })}</span>{/if}
          {#if theirsNewer}<span class="newer">{t('journal.newer')}</span>{/if}
        </p>
        {#if c.theirs}
          {#if diff[1]}<p class="diff">{diff[1]}</p>{/if}
          {#if c.theirs.title}<h3>{c.theirs.title}</h3>{/if}
          <p class="text">{c.theirs.body}</p>
        {:else}
          <p class="text gone">{t('journal.deleted')}</p>
        {/if}
      </div>
    </div>
    <div class="act">
      <button class="chip" disabled={busy} onclick={() => keepVersion(which, item, 'thisPc')}>{t('journal.keepThisPc')}</button>
      <button class="chip" disabled={busy} onclick={() => keepVersion(which, item, 'gameJournal')}>{t('journal.keepGameJournal')}</button>
    </div>
  </div>
{/snippet}

{#snippet more(id: string, label: string, onedit: () => void)}
  <ActionMenu
    {label}
    bind:open={() => menuOpen[id] ?? false, (o) => (menuOpen[id] = o)}
    actions={[
      { label: t('journal.edit'), run: onedit, movesFocus: true },
      { label: t('journal.deleteEllipsis'), run: () => askDelete(id), danger: true, movesFocus: true },
    ]}
  >
    {#snippet trigger({ props })}
      <button {...props} class="dots" data-more={id} aria-label={label}>
        <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"
          ><circle cx="3.5" cy="8" r="1.3" /><circle cx="8" cy="8" r="1.3" /><circle cx="12.5" cy="8" r="1.3" /></svg
        >
      </button>
    {/snippet}
  </ActionMenu>
{/snippet}

{#snippet askRow(which: 'entry' | 'review', id: string)}
  <div class="confirm">
    <span>{t(which === 'entry' ? 'journal.askDelete' : 'review.askDelete')}</span>
    <button class="chip danger" disabled={busy} onclick={() => confirmDelete(which, id)}>{t('common.delete')}</button>
    <button class="chip keep" onclick={() => cancelDelete(id)}>{t('common.cancel')}</button>
  </div>
{/snippet}

<!-- A toggle chip: filled with a check while on. -->
{#snippet toggle(label: string, on: boolean, set: (on: boolean) => void)}
  <button type="button" class="toggle" aria-pressed={on} onclick={() => set(!on)}>
    {#if on}<svg viewBox="0 0 24 24" width="14" height="14" aria-hidden="true"><path d="M5 12l5 5 9-10" /></svg>{/if}
    {label}
  </button>
{/snippet}

<!-- Save and, for an open editor, Cancel; or the question before throwing away what was written. -->
{#snippet buttons(form: Form, asking: boolean, save: () => void)}
  {#if asking}
    <span class="ask">{t('journal.askDiscard')}</span>
    <button type="button" class="danger-text" onclick={() => discard(form)}>{t('journal.discard')}</button>
    <button type="button" id="{form}-keep" onclick={() => keep(form)}>{t('journal.keepEditing')}</button>
  {:else}
    {#if form !== 'compose'}<button type="button" onclick={() => leave(form)}>{t('common.cancel')}</button>{/if}
    <button type="button" class="glass" disabled={busy} onclick={save}>{t('common.save')}</button>
  {/if}
{/snippet}

{#snippet entryForm(form: 'compose' | 'edit', d: EntryDraft, meta: string, asking: boolean, save: () => void)}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <form
    class="composer"
    aria-label={form === 'compose' ? t('journal.new') : t('journal.edit')}
    onsubmit={(e) => {
      e.preventDefault()
      save()
    }}
    onkeydown={(e) => keys(e, form, save)}
  >
    <label class="visually-hidden" for="{form}-body">{t('journal.body')}</label>
    <textarea id="{form}-body" rows="3" maxlength="50000" placeholder={t('journal.prompt')} bind:value={d.body}></textarea>
    <div class="bar">
      {#if !asking}<span class="bar-meta">{meta}</span>{/if}
      <div class="bar-end">
        {#if !asking}
          {@render toggle(t('journal.spoilers'), d.spoilers, (on) => (d.spoilers = on))}
          {@render toggle(t('journal.private'), d.private, (on) => (d.private = on))}
        {/if}
        {@render buttons(form, asking, save)}
      </div>
    </div>
  </form>
{/snippet}

<div class="cols" bind:this={root}>
  <div class="col">
    <section class="panel" aria-labelledby="journal-heading" aria-busy={view === undefined}>
      <div class="head">
        <h2 id="journal-heading">{t('journal.heading')}</h2>
      </div>
      {#if failed}
        <p class="error" role="alert">{failed}</p>
      {:else if view === undefined}
        <div class="skeleton" aria-hidden="true"><span></span><span></span><span></span></div>
      {:else}
        {@render entryForm('compose', compose, composerMeta(view.sessionMinutes), composeAsk, saveNew)}
        {#each view.entries as e (e.id)}
          {#if editing && editing.id === e.id}
            <div class="item">{@render entryForm('edit', editing, entryMeta(e), editAsk, saveEdit)}</div>
          {:else if e.conflict}
            <article class="item" aria-label={e.title ?? entryMeta(e)}>
              <div class="meta"><span>{entryMeta(e)}</span></div>
              {@render conflict('entry', e)}
            </article>
          {:else}
            <article class="item" aria-label={e.title ?? entryMeta(e)}>
              <div class="meta">
                <span>{entryMeta(e)}</span>
                <!-- Hidden while an entry is being edited, so nothing replaces its text unasked. -->
                {#if !editing}{@render more(e.id, t('journal.entryActions'), () => editEntry(e))}{/if}
              </div>
              {#if e.title}<h3>{e.title}</h3>{/if}
              {#if e.spoilerLevel === 'major' && !shown[e.id]}
                <p class="spoil">{t('journal.majorSpoilers')}<button class="chip" onclick={() => (shown[e.id] = true)}>{t('journal.show')}</button></p>
              {:else}
                {#if e.spoilerLevel === 'minor'}<p class="spoil">{t('journal.minorSpoilers')}</p>{/if}
                <p class="text">{e.body}</p>
              {/if}
              {#if confirming === e.id}{@render askRow('entry', e.id)}{/if}
            </article>
          {/if}
        {/each}
        {#if !view.entries.length}<p class="empty">{t('journal.empty')}</p>{/if}
      {/if}
    </section>
    {#if entryError}<p class="error" role="alert">{entryError}</p>{/if}
  </div>

  <div class="col">
    <section class="panel" aria-labelledby="review-heading" aria-busy={view === undefined}>
      <div class="head">
        <h2 id="review-heading">{t('review.heading')}</h2>
        {#if view?.review && !view.review.conflict && !review}{@render more(view.review.id, t('review.actions'), () => openReview(view!.review))}{/if}
      </div>
      {#if view === undefined}
        {#if !failed}<div class="skeleton" aria-hidden="true"><span></span><span></span></div>{/if}
      {:else if review}
        {@render reviewEditor(review)}
      {:else if view.review?.conflict}
        {@render conflict('review', view.review)}
      {:else if view.review}
        {@render shownReview(view.review, true)}
        {#if confirming === view.review.id}{@render askRow('review', view.review.id)}{/if}
      {:else}
        <p class="empty">{t('review.empty')}</p>
        <button class="chip" id="review-write" onclick={() => openReview(null)}>{t('review.write')}</button>
      {/if}
      {#if view?.others.length}
        <h3 class="sub">{t('review.others')}</h3>
        {#each view.others as r (r.id)}
          <div class="item">
            {#if r.conflict}{@render conflict('review', r)}{:else}{@render shownReview(r, false)}{/if}
          </div>
        {/each}
      {/if}
    </section>
    {#if reviewError}<p class="error" role="alert">{reviewError}</p>{/if}
  </div>
</div>

{#snippet shownReview(r: Review, own: boolean)}
  {#if r.title}<h3>{r.title}</h3>{/if}
  <p class="text">{r.body}</p>
  {#if own}
    <p class="tags">
      <span>{t(r.status === 'published' ? 'review.published' : 'review.draft')}</span>{#if r.containsSpoilers}<span>{t('review.containsSpoilers')}</span>{/if}
    </p>
  {/if}
{/snippet}

{#snippet reviewEditor(d: ReviewDraft)}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <form
    class="composer"
    aria-label={d.id ? t('journal.edit') : t('review.write')}
    onsubmit={(e) => {
      e.preventDefault()
      saveReview()
    }}
    onkeydown={(e) => keys(e, 'review', saveReview)}
  >
    <label class="visually-hidden" for="review-body">{t('review.body')}</label>
    <textarea id="review-body" rows="6" maxlength="100000" placeholder={t('review.body')} bind:value={d.body}></textarea>
    <div class="bar">
      <div class="bar-end">
        {#if !reviewAsk}
          {@render toggle(t('review.containsSpoilers'), d.spoilers, (on) => (d.spoilers = on))}
          {@render toggle(t('review.published'), d.published, (on) => (d.published = on))}
        {/if}
        {@render buttons('review', reviewAsk, saveReview)}
      </div>
    </div>
  </form>
{/snippet}

<style>
  .cols {
    display: grid;
    grid-template-columns: minmax(0, 1.7fr) minmax(0, 1fr);
    align-items: start;
    gap: 16px;
    margin-top: 16px;
  }

  .col {
    min-width: 0;
  }

  .panel {
    padding: 16px;
    border-radius: 12px;
    background: var(--glass);
    border: 1px solid var(--glass-line);
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: 28px;
    margin-bottom: 4px;
  }

  h2 {
    margin: 0;
    font-size: 12px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.08em;
    color: var(--text-2);
  }

  h3 {
    margin: 4px 0 2px;
    font-size: 14px;
    font-weight: 600;
  }

  h3.sub {
    margin: 16px 0 0;
    font-size: 13px;
    font-weight: 400;
    color: var(--text-3);
  }

  .item {
    padding: 12px 0;
  }

  .item + .item,
  .composer + .item {
    border-top: 1px solid var(--glass-line);
  }

  /* As tall as the ⋯ button, so rows don't move while it is hidden. */
  .meta {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: 24px;
    font-size: 13px;
    color: var(--text-3);
    font-variant-numeric: tabular-nums;
  }

  .text {
    margin: 0;
    color: var(--text-2);
    line-height: 1.55;
    white-space: pre-line;
    overflow-wrap: anywhere;
  }

  .spoil {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 4px 0;
    font-size: 13px;
    color: var(--text-3);
  }

  .empty {
    margin: 4px 0 12px;
    font-size: 13px;
    color: var(--text-2);
  }

  .tags {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 8px 0;
  }

  .tags span {
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--glass-hover);
    font-size: 11px;
    color: var(--text-2);
  }

  .chip {
    display: inline-flex;
    align-items: center;
    height: 28px;
    padding: 0 10px;
    font-size: 13px;
    border-radius: 999px;
    background: var(--glass-hover);
    border: 1px solid var(--glass-line);
    color: var(--text);
  }

  .chip:hover:not(:disabled) {
    background: var(--glass-on);
  }

  .chip.danger,
  .danger-text {
    color: var(--danger-text);
  }

  .dots {
    flex: none;
    display: grid;
    place-items: center;
    width: 24px;
    height: 24px;
    padding: 0;
    border-radius: 999px;
    background: var(--glass-hover);
    color: var(--text-2);
    fill: currentColor;
  }

  .dots:hover:not(:disabled) {
    background: var(--glass-on);
    color: var(--text);
  }

  .confirm {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
    font-size: 13px;
    color: var(--text-2);
  }

  .confirm span {
    margin-right: auto;
  }

  /* The text and its bar in one framed box: the journal's composer and every edit. */
  .composer {
    margin: 4px 0 12px;
    padding: 10px 12px;
    border-radius: 10px;
    background: var(--glass);
    border: 1px solid var(--glass-line);
  }

  .item .composer {
    margin: 4px 0 0;
  }

  textarea {
    display: block;
    width: 100%;
    min-height: 64px;
    padding: 0;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    line-height: 1.5;
    resize: vertical;
  }

  textarea::placeholder {
    color: var(--text-3);
  }

  /* The box is the field: its focus ring stands for the text's. */
  textarea:focus-visible {
    outline: none;
  }

  .composer:focus-within {
    border-color: var(--glass-on-line);
  }

  .composer:has(textarea:focus-visible) {
    outline: 2px solid var(--focus);
    outline-offset: 2px;
  }

  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
  }

  .bar-meta {
    font-size: 13px;
    color: var(--text-3);
    font-variant-numeric: tabular-nums;
  }

  .bar-end {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    margin-left: auto;
  }

  .bar-end button {
    padding: 6px 14px;
  }

  .bar-end .toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 28px;
    padding: 0 10px;
    font-size: 12px;
    border-radius: 999px;
    background: none;
    border: 1px solid var(--glass-line);
    color: var(--text-2);
  }

  .toggle:hover:not(:disabled) {
    background: var(--glass-hover);
    color: var(--text);
  }

  .toggle[aria-pressed='true'] {
    background: var(--glass-on);
    border-color: var(--glass-on-line);
    color: var(--text);
  }

  .toggle svg {
    fill: none;
    stroke: currentColor;
    stroke-width: 2.6;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .act {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 4px;
  }

  .act button {
    padding: 6px 14px;
  }

  .ask {
    margin-right: auto;
    font-size: 13px;
    color: var(--text-2);
  }

  .clash-line {
    margin: 4px 0 8px;
    font-size: 13px;
    color: var(--warn);
  }

  .sides {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 8px;
  }

  .side {
    min-width: 0;
    padding: 10px 12px;
    border-radius: 10px;
    background: var(--glass);
    border: 1px solid var(--glass-line);
  }

  .side-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 8px;
    margin: 0 0 4px;
    font-size: 12px;
    color: var(--text-3);
    font-variant-numeric: tabular-nums;
  }

  .side-name {
    font-weight: 600;
    color: var(--text-2);
  }

  .newer {
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--glass-on);
    color: var(--text);
  }

  .diff {
    margin: 0 0 4px;
    font-size: 12px;
    color: var(--text-2);
  }

  .gone {
    font-style: italic;
    color: var(--text-3);
  }

  .clash .act {
    margin-top: 8px;
  }

  .error {
    margin: 8px 0 0;
    padding: 8px 12px;
    border-radius: 10px;
    border: 1px solid rgb(239 68 68 / 0.35);
    font-size: 13px;
    color: var(--error-text);
  }

  .skeleton {
    display: flex;
    flex-direction: column;
    padding: 8px 0;
  }

  .skeleton span {
    display: block;
    height: 10px;
    margin: 6px 0;
    border-radius: 5px;
    background: var(--glass-hover);
  }

  .skeleton span:last-child {
    width: 60%;
  }
</style>

<script lang="ts">
  import { RadioGroup } from 'bits-ui'
  import { tick } from 'svelte'
  import * as api from './api'
  import {
    commands,
    type JournalEntry,
    type JournalView,
    type KeepSide,
    type Review,
    type Theirs,
    type ReviewStatus,
    type SpoilerLevel,
    type Visibility,
  } from './bindings'
  import ActionMenu from './ActionMenu.svelte'
  import ChoiceMenu from './ChoiceMenu.svelte'
  import { dayLabel, dayValue, durationOf, editedLabel, entryMeta, fromDayValue, hoursMinutes, localDay } from './format'
  import { oneDecimal, t } from './i18n'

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

  type EntryDraft = {
    id: string | null
    /** When the entry being edited was last edited, as shown; the save is refused if it changed since. */
    seen: number | null
    title: string
    body: string
    day: string
    hours: number | null
    minutes: number | null
    mood: string
    spoiler: SpoilerLevel
    visibility: Visibility
  }
  type ReviewDraft = {
    id: string | null
    seen: number | null
    rating: number | null
    title: string
    body: string
    spoilers: boolean
    visibility: Visibility
    status: ReviewStatus
  }

  let entry = $state<EntryDraft | null>(null)
  let entryStart = ''
  let entryAsk = $state(false)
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
  let entryVisOpen = $state(false)
  let reviewVisOpen = $state(false)
  let root = $state<HTMLElement>()

  const visibilities = $derived((['private', 'unlisted', 'public'] as const).map((value) => ({ value, label: t(`journal.visibility.${value}`) })))
  const spoilerLevels = ['none', 'minor', 'major'] as const

  // Another game: drop what was being written for the last one.
  $effect(() => {
    void gameKey
    entry = review = null
    entryError = reviewError = confirming = null
    entryAsk = reviewAsk = false
    shown = {}
  })

  // The item being edited is gone (deleted on Game Journal, or another account's): its text stays as a new one.
  $effect(() => {
    if (!view) return
    if (entry?.id && !view.entries.some((e) => e.id === entry!.id)) entry = { ...entry, id: null, seen: null }
    if (review?.id && view.review?.id !== review.id) review = { ...review, id: null, seen: null }
  })

  async function focus(selector: string) {
    await tick()
    root?.querySelector<HTMLElement>(selector)?.focus()
  }

  function newEntry() {
    entry = {
      id: null,
      seen: null,
      title: '',
      body: '',
      day: dayValue(localDay(Date.now())),
      hours: null,
      minutes: null,
      mood: '',
      spoiler: 'none',
      visibility: 'private',
    }
    open('entry')
  }

  function editEntry(e: JournalEntry) {
    const d = e.durationMinutes
    entry = {
      id: e.id,
      seen: e.version,
      title: e.title ?? '',
      body: e.body,
      day: e.playedAt === null ? '' : dayValue(e.playedAt),
      hours: d === null ? null : Math.floor(d / 60),
      minutes: d === null ? null : d % 60,
      mood: e.mood ?? '',
      spoiler: e.spoilerLevel,
      visibility: e.visibility,
    }
    open('entry')
  }

  function newReview(r: Review | null) {
    review = r
      ? {
          id: r.id,
          seen: r.version,
          rating: r.rating,
          title: r.title ?? '',
          body: r.body,
          spoilers: r.containsSpoilers,
          visibility: r.visibility,
          status: r.status,
        }
      : { id: null, seen: null, rating: null, title: '', body: '', spoilers: false, visibility: 'private', status: 'draft' }
    open('review')
  }

  function open(which: 'entry' | 'review') {
    confirming = null
    if (which === 'entry') {
      entryStart = JSON.stringify(entry)
      entryAsk = false
      entryError = null
    } else {
      reviewStart = JSON.stringify(review)
      reviewAsk = false
      reviewError = null
    }
    focus(`#${which}-${which === 'entry' ? 'title' : 'rating'}`)
  }

  /** Closes an editor and puts focus back where it was opened from. */
  function close(which: 'entry' | 'review') {
    const id = which === 'entry' ? entry?.id : review?.id
    if (which === 'entry') entry = null
    else review = null
    focus(id ? `[data-more="${id}"]` : which === 'entry' ? '#journal-new' : '#review-write')
  }

  /** Runs a change of item `id` (null for a new one); a refusal because it changed meanwhile shows its new version. */
  async function run(which: 'entry' | 'review', id: string | null, call: () => Promise<JournalView>, after: () => void = () => {}) {
    if (busy) return
    busy = true
    try {
      onview(await call())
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
      const draft = which === 'entry' ? entry : review
      if (fresh && draft?.id === id) draft.seen = fresh.version
      // A delete question asked about the old version; the owner confirms again against the new one.
      if (confirming === id) confirming = null
    } catch {
      // The error shown already says what happened.
    }
  }

  function saveEntry() {
    const d = entry
    if (!d) return
    // Text a number field can't parse ("-", "1e") binds as empty; it must not save as no time played.
    const unparsed = ['#entry-hours', '#entry-minutes'].some((s) => root?.querySelector<HTMLInputElement>(s)?.validity.badInput)
    const duration = unparsed ? undefined : durationOf(d.hours, d.minutes)
    if (duration === undefined) {
      entryError = t('journal.badDuration')
      return
    }
    entryError = null
    run(
      'entry',
      d.id,
      () =>
        commands.saveJournalEntry(gameKey, d.id, d.seen, {
          title: d.title,
          body: d.body,
          playedAt: fromDayValue(d.day),
          durationMinutes: duration,
          mood: d.mood,
          spoilerLevel: d.spoiler,
          visibility: d.visibility,
        }),
      () => close('entry'),
    )
  }

  function saveReview(status: ReviewStatus) {
    const d = review
    if (!d) return
    run(
      'review',
      d.id,
      () =>
        commands.saveReview(gameKey, d.id, d.seen, {
          title: d.title,
          body: d.body,
          rating: Number.isFinite(d.rating) ? d.rating : null,
          containsSpoilers: d.spoilers,
          visibility: d.visibility,
          status,
        }),
      () => close('review'),
    )
  }

  /** The version of the item whose delete is being asked, as it was when the question opened. */
  let confirmingVersion = -1

  function askDelete(id: string) {
    const shown = view?.entries.find((e) => e.id === id) ?? (view?.review?.id === id ? view.review : undefined)
    confirming = id
    confirmingVersion = shown?.version ?? -1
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
        focus(which === 'entry' ? '#journal-new' : '#review-write')
      },
    )
  }

  function cancelDelete(id: string) {
    confirming = null
    focus(`[data-more="${id}"]`)
  }

  /** Ctrl+Enter saves; Escape closes at once when nothing changed, else asks first. */
  function keys(e: KeyboardEvent, which: 'entry' | 'review', save: () => void) {
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault()
      save()
    } else if (e.key === 'Escape') {
      e.preventDefault()
      leave(which)
    }
  }

  function leave(which: 'entry' | 'review') {
    const changed = which === 'entry' ? JSON.stringify(entry) !== entryStart : JSON.stringify(review) !== reviewStart
    if (!changed) return close(which)
    if (which === 'entry') entryAsk = true
    else reviewAsk = true
    focus(`#${which}-keep`)
  }

  function keep(which: 'entry' | 'review') {
    if (which === 'entry') entryAsk = false
    else reviewAsk = false
    focus(`#${which}-body`)
  }

  const visLabel = (v: Visibility) => t(`journal.visibility.${v}`)

  /** The synced fields besides title and text that differ between the two sides, one short line for each. */
  function differences(item: JournalEntry | Review, theirs: Theirs): [string, string] {
    const pairs: [string, string][] = []
    const add = (same: boolean, mine: string, other: string) => {
      if (!same) pairs.push([mine, other])
    }
    const spoilerLevel = (l: SpoilerLevel | null) => `${t('journal.spoilers')}: ${t(`journal.spoiler.${l ?? 'none'}`)}`
    const rating = (r: number | null) => (r === null ? t('review.noRating') : t('review.ratingNamed', { rating: oneDecimal(r) }))
    if ('playedAt' in item) {
      const day = (d: number | null) => (d === null ? t('journal.noDay') : dayLabel(d))
      const time = (m: number | null) => (m === null ? t('journal.noTime') : hoursMinutes(m))
      add(item.playedAt === theirs.playedAt, day(item.playedAt), day(theirs.playedAt))
      add(item.durationMinutes === theirs.durationMinutes, time(item.durationMinutes), time(theirs.durationMinutes))
      add(item.mood === theirs.mood, item.mood ?? t('journal.noMood'), theirs.mood ?? t('journal.noMood'))
      add(item.spoilerLevel === theirs.spoilerLevel, spoilerLevel(item.spoilerLevel), spoilerLevel(theirs.spoilerLevel))
    } else {
      add(item.rating === theirs.rating, rating(item.rating), rating(theirs.rating))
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
      () => focus(which === 'entry' ? '#journal-new' : 'section[aria-labelledby="review-heading"] .dots, #review-write'),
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

{#snippet visMenu(which: 'entry' | 'review', value: Visibility, set: (v: Visibility) => void)}
  <div class="f">
    <span class="label" id="{which}-vis-label">{t('journal.visibility')}</span>
    <ChoiceMenu
      bind:value={() => value, set}
      options={visibilities}
      label={t('journal.visibility')}
      bind:open={() => (which === 'entry' ? entryVisOpen : reviewVisOpen), (o) => (which === 'entry' ? (entryVisOpen = o) : (reviewVisOpen = o))}
    >
      {#snippet trigger({ props })}
        <button {...props} class="field menu" aria-labelledby="{which}-vis-label {which}-vis-value"
          ><span id="{which}-vis-value">{visLabel(value)}</span><svg viewBox="0 0 12 12" width="12" height="12" aria-hidden="true"
            ><path d="M3 4.5 6 7.5 9 4.5" fill="none" stroke="currentColor" stroke-width="1.5" /></svg
          ></button
        >
      {/snippet}
    </ChoiceMenu>
  </div>
{/snippet}

{#snippet buttonRow(which: 'entry' | 'review', buttons: { label: string; run: () => void }[])}
  <div class="act">
    {#if which === 'entry' ? entryAsk : reviewAsk}
      <span class="ask">{t('journal.askDiscard')}</span>
      <button class="danger-text" onclick={() => close(which)}>{t('journal.discard')}</button>
      <button id="{which}-keep" onclick={() => keep(which)}>{t('journal.keepEditing')}</button>
    {:else}
      <button onclick={() => leave(which)}>{t('common.cancel')}</button>
      {#each buttons as b (b.label)}
        <button class="glass" disabled={busy} onclick={b.run}>{b.label}</button>
      {/each}
    {/if}
  </div>
{/snippet}

<div class="cols" bind:this={root}>
  <div class="col">
    <section class="panel" aria-labelledby="journal-heading" aria-busy={view === undefined}>
      <div class="head">
        <h2 id="journal-heading">{t('journal.heading')}</h2>
        {#if view && !entry}
          <button class="chip" id="journal-new" onclick={newEntry}>{t('journal.new')}</button>
        {/if}
      </div>
      {#if failed}
        <p class="error" role="alert">{failed}</p>
      {:else if view === undefined}
        <div class="skeleton" aria-hidden="true"><span></span><span></span><span></span></div>
      {:else}
        {#if entry && entry.id === null}
          {@render entryEditor(entry)}
        {/if}
        {#each view.entries as e (e.id)}
          {#if entry && entry.id === e.id}
            {@render entryEditor(entry)}
          {:else if e.conflict}
            <article class="item" aria-label={e.title ?? entryMeta(e)}>
              <div class="meta"><span>{entryMeta(e)}</span></div>
              {@render conflict('entry', e)}
            </article>
          {:else}
            <article class="item" aria-label={e.title ?? entryMeta(e)}>
              <div class="meta">
                <span>{entryMeta(e)}</span>
                <!-- Hidden while an entry is being written, so nothing replaces its text unasked. -->
                {#if !entry}{@render more(e.id, t('journal.entryActions'), () => editEntry(e))}{/if}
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
        {#if !view.entries.length && !entry}<p class="empty">{t('journal.empty')}</p>{/if}
      {/if}
    </section>
    {#if entryError}<p class="error" role="alert">{entryError}</p>{/if}
  </div>

  <div class="col">
    <section class="panel" aria-labelledby="review-heading" aria-busy={view === undefined}>
      <div class="head">
        <h2 id="review-heading">{t('review.heading')}</h2>
        {#if view?.review && !view.review.conflict && !review}{@render more(view.review.id, t('review.actions'), () => newReview(view!.review))}{/if}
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
        <button class="chip" id="review-write" onclick={() => newReview(null)}>{t('review.write')}</button>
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
  {#if r.rating !== null}
    <p class="rating">
      <span class="visually-hidden">{t('review.ratingNamed', { rating: oneDecimal(r.rating) })}</span>
      <span aria-hidden="true">{oneDecimal(r.rating)} <small>{t('review.outOf')}</small></span>
    </p>
  {/if}
  {#if own}
    <p class="tags">
      <span>{t(r.status === 'published' ? 'review.published' : 'review.draft')}</span><span>{visLabel(r.visibility)}</span>{#if r.containsSpoilers}<span
          >{t('review.containsSpoilers')}</span
        >{/if}
    </p>
  {/if}
  {#if r.title}<h3>{r.title}</h3>{/if}
  <p class="text">{r.body}</p>
{/snippet}

{#snippet entryEditor(d: EntryDraft)}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <form
    class="editor"
    aria-label={d.id ? t('journal.edit') : t('journal.new')}
    onsubmit={(e) => {
      e.preventDefault()
      saveEntry()
    }}
    onkeydown={(e) => keys(e, 'entry', saveEntry)}
  >
    <div class="f">
      <label for="entry-title">{t('journal.title')}</label>
      <input id="entry-title" type="text" maxlength="160" placeholder={t('addGame.optional')} bind:value={d.title} />
    </div>
    <div class="f">
      <label for="entry-body">{t('journal.body')}</label>
      <textarea id="entry-body" rows="5" maxlength="50000" bind:value={d.body}></textarea>
    </div>
    <div class="row3">
      <div class="f">
        <label for="entry-day">{t('journal.playedOn')}</label>
        <input id="entry-day" type="date" bind:value={d.day} />
      </div>
      <fieldset class="f">
        <legend>{t('journal.playedFor')}</legend>
        <div class="duration">
          <input id="entry-hours" type="number" min="0" max="1666" inputmode="numeric" bind:value={d.hours} />
          <label for="entry-hours"><span aria-hidden="true">{t('journal.hoursShort')}</span><span class="visually-hidden">{t('journal.hours')}</span></label>
          <input id="entry-minutes" type="number" min="0" max="59" inputmode="numeric" bind:value={d.minutes} />
          <label for="entry-minutes"
            ><span aria-hidden="true">{t('journal.minutesShort')}</span><span class="visually-hidden">{t('journal.minutes')}</span></label
          >
        </div>
      </fieldset>
      <div class="f">
        <label for="entry-mood">{t('journal.mood')}</label>
        <input id="entry-mood" type="text" maxlength="80" placeholder={t('addGame.optional')} bind:value={d.mood} />
      </div>
    </div>
    <div class="row3">
      <div class="f wide">
        <span class="label" id="entry-spoilers">{t('journal.spoilers')}</span>
        <RadioGroup.Root orientation="horizontal" aria-labelledby="entry-spoilers" bind:value={() => d.spoiler, (v) => (d.spoiler = v as SpoilerLevel)}>
          {#snippet child({ props })}
            <div {...props} class="seg">
              {#each spoilerLevels as level (level)}
                <RadioGroup.Item value={level}>
                  {#snippet child({ props })}<button {...props} type="button">{t(`journal.spoiler.${level}`)}</button>{/snippet}
                </RadioGroup.Item>
              {/each}
            </div>
          {/snippet}
        </RadioGroup.Root>
      </div>
      {@render visMenu('entry', d.visibility, (v) => (d.visibility = v))}
    </div>
    {@render buttonRow('entry', [{ label: t('common.save'), run: saveEntry }])}
  </form>
{/snippet}

{#snippet reviewEditor(d: ReviewDraft)}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <form
    class="editor"
    aria-label={d.id ? t('journal.edit') : t('review.write')}
    onsubmit={(e) => {
      e.preventDefault()
      saveReview(d.status)
    }}
    onkeydown={(e) => keys(e, 'review', () => saveReview(d.status))}
  >
    <div class="f">
      <label for="review-rating">{t('review.rating')}</label>
      <input id="review-rating" class="short" type="number" min="0" max="10" step="0.1" placeholder={t('addGame.optional')} bind:value={d.rating} />
    </div>
    <div class="f">
      <label for="review-title">{t('journal.title')}</label>
      <input id="review-title" type="text" maxlength="160" placeholder={t('addGame.optional')} bind:value={d.title} />
    </div>
    <div class="f">
      <label for="review-body">{t('review.body')}</label>
      <textarea id="review-body" rows="6" maxlength="100000" bind:value={d.body}></textarea>
    </div>
    <label class="check"><input type="checkbox" bind:checked={d.spoilers} />{t('review.containsSpoilers')}</label>
    {@render visMenu('review', d.visibility, (v) => (d.visibility = v))}
    {@render buttonRow(
      'review',
      d.status === 'published'
        ? [{ label: t('common.save'), run: () => saveReview('published') }]
        : [
            { label: t('review.saveDraft'), run: () => saveReview('draft') },
            { label: t('review.publish'), run: () => saveReview('published') },
          ],
    )}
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
  .editor + .item,
  .item + .editor {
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

  .rating {
    margin: 0;
    font-size: 28px;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
  }

  .rating small {
    font-size: 14px;
    font-weight: 400;
    color: var(--text-3);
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

  .editor {
    padding: 8px 0 4px;
  }

  .f {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    margin: 0 0 10px;
    padding: 0;
    border: 0;
  }

  .f > label,
  .f > legend,
  .label {
    padding: 0;
    margin-bottom: 4px;
    font-size: 12px;
    color: var(--text-2);
  }

  input[type='text'],
  input[type='number'],
  input[type='date'],
  textarea,
  .field {
    width: 100%;
    min-width: 0;
    height: 36px;
    padding: 0 10px;
    border-radius: 10px;
    background: var(--glass);
    border: 1px solid var(--glass-line);
    color: var(--text);
    font: inherit;
  }

  input::placeholder,
  textarea::placeholder {
    color: var(--text-3);
  }

  textarea {
    height: auto;
    min-height: 96px;
    padding: 8px 10px;
    line-height: 1.5;
    resize: vertical;
  }

  input.short {
    width: 120px;
  }

  .field.menu {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    text-align: left;
  }

  .field.menu:hover:not(:disabled) {
    background: var(--glass-hover);
  }

  .row3 {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 8px;
  }

  .row3 .wide {
    grid-column: span 2;
  }

  .duration {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .duration input {
    flex: 1;
  }

  .duration label {
    flex: none;
    font-size: 13px;
    color: var(--text-2);
  }

  .seg {
    display: flex;
    gap: 2px;
    height: 36px;
    padding: 2px;
    border-radius: 10px;
    background: var(--glass);
    border: 1px solid var(--glass-line);
  }

  .seg button {
    flex: 1;
    padding: 0 8px;
    border-radius: 8px;
    background: none;
    color: var(--text-2);
  }

  .seg button:hover:not([aria-checked='true']) {
    background: var(--glass-hover);
    color: var(--text);
  }

  .seg button[aria-checked='true'] {
    background: var(--glass-on);
    color: var(--text);
  }

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 10px;
    cursor: pointer;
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

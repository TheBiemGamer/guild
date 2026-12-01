<script lang="ts" module>
  const STAR = 'M12 2.8l2.8 5.9 6.4.8-4.7 4.4 1.2 6.4L12 17.2l-5.7 3.1 1.2-6.4-4.7-4.4 6.4-.8z'
  const STARS = [0, 1, 2, 3, 4]
</script>

<script lang="ts">
  import { keyedScore, pickedScore, scoreLabel, starFill } from './format'
  import { t } from './i18n'

  let {
    score,
    onpick,
  }: {
    /** Half stars 1–10; null is no score. */
    score: number | null
    /** The owner picked a score (null clears it). */
    onpick: (score: number | null) => void
  } = $props()

  const id = $props.id()
  /** What the pointer over the stars would pick, shown until it leaves. */
  let preview = $state<number | null | undefined>(undefined)
  const shown = $derived(preview === undefined ? score : preview)

  const rightHalf = (e: MouseEvent) => {
    const box = (e.currentTarget as HTMLElement).getBoundingClientRect()
    return e.clientX - box.left >= box.width / 2
  }

  function keydown(e: KeyboardEvent) {
    const next = keyedScore(score, e.key)
    if (next === undefined) return
    e.preventDefault()
    if (next !== score) onpick(next)
  }
</script>

<!-- One slider for the keyboard; each star's halves take clicks. -->
<div
  class="stars"
  role="slider"
  tabindex="0"
  aria-label={t('score.label')}
  aria-valuemin={0}
  aria-valuemax={5}
  aria-valuenow={(score ?? 0) / 2}
  aria-valuetext={scoreLabel(score)}
  onkeydown={keydown}
  onpointerleave={() => (preview = undefined)}
>
  {#each STARS as star (star)}
    {@const fill = starFill(shown, star)}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <span
      class="star {fill}"
      onpointermove={(e) => (preview = pickedScore(null, star, rightHalf(e)))}
      onclick={(e) => {
        preview = undefined
        onpick(pickedScore(score, star, rightHalf(e)))
      }}
    >
      <svg viewBox="0 0 24 24" width="20" height="20" aria-hidden="true">
        <clipPath id="{id}-{star}"><rect width="12" height="24" /></clipPath>
        <path class="back" d={STAR} />
        <path class="front" d={STAR} clip-path={fill === 'half' ? `url(#${id}-${star})` : undefined} />
      </svg>
    </span>
  {/each}
</div>

<style>
  /* A glass chip as tall as the ⋯ button beside it. The stars take the text color, so Play stays the one bright element. */
  .stars {
    display: inline-flex;
    align-items: center;
    height: 44px;
    padding: 0 10px;
    border-radius: 999px;
    background: var(--glass-on);
    border: 1px solid var(--glass-on-line);
    cursor: pointer;
  }

  .stars:hover {
    background: rgb(255 255 255 / 0.22);
  }

  .star {
    display: grid;
    place-items: center;
    width: 24px;
    height: 44px;
  }

  .back {
    fill: rgb(255 255 255 / 0.4);
  }

  .front {
    fill: var(--text);
  }

  .empty .front {
    display: none;
  }
</style>

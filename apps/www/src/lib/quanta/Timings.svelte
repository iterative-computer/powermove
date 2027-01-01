<script lang="ts">
  import ChevronDown from '@lucide/svelte/icons/chevron-down';
  import { BENCHMARKS, BOTH_NOTE, EXCEPTIONS, MEDIAN_CLAIM, METHOD, faster, short, type Pair } from './benchmarks';

  const modes = [{ name: 'Fast quality', key: 'fast' }, { name: 'High quality', key: 'high' }] as const;
  let all = $state(false);
</script>

{#snippet time(pair: Pair | undefined, side: 'quanta' | 'cycles')}
  <td class="tabular {pair && faster(pair) === side ? `win ${side}` : ''}">{pair ? short(pair[side]) : 'not measured'}</td>
{/snippet}

<section class="split" aria-labelledby="timings-title">
  <div class="lead">
    <h2 id="timings-title">Speed at the <br />same quality.</h2>
    <p><strong>{MEDIAN_CLAIM}</strong> at the median of eight video scenes.</p>
    <p>{EXCEPTIONS}</p>
    <details>
      <summary>How we measured <span><ChevronDown size={17} /></span></summary>
      {#each METHOD as line (line)}<p>{line}</p>{/each}
    </details>
  </div>

  <div class="results">
    <button aria-expanded={all} aria-controls="timings" onclick={() => (all = !all)}>
      {all ? 'Hide benchmarks' : `View all ${BENCHMARKS.length} benchmarks`}<span><ChevronDown size={18} /></span>
    </button>
    <div class="card" class:all id="timings">
      <h3>Time per 720p video frame</h3>
      <p>Each pair is the time to reach the same quality.</p>
      <table class="wide">
        <colgroup><col class="scene" /><col span="4" /></colgroup>
        <thead>
          <tr class="modes">
            <td></td>
            {#each modes as mode (mode.key)}<th colspan="2" scope="colgroup"><span>{mode.name}</span></th>{/each}
          </tr>
          <tr class="sides">
            <th scope="col">Scene</th>
            {#each modes as mode (mode.key)}<th scope="col">Quanta</th><th scope="col">Cycles</th>{/each}
          </tr>
        </thead>
        <tbody>
          {#each BENCHMARKS as row (row.scene)}
            <tr>
              <th scope="row">{row.scene}</th>
              {#each modes as mode (mode.key)}
                {@render time(row[mode.key], 'quanta')}
                {@render time(row[mode.key], 'cycles')}
              {/each}
            </tr>
          {/each}
        </tbody>
      </table>
      {#each BENCHMARKS as row (row.scene)}
        <table class="narrow">
          <caption>{row.scene}</caption>
          <thead><tr><td></td><th scope="col">Quanta</th><th scope="col">Cycles</th></tr></thead>
          <tbody>
            {#each modes as mode (mode.key)}
              <tr>
                <th scope="row">{mode.name}</th>
                {@render time(row[mode.key], 'quanta')}
                {@render time(row[mode.key], 'cycles')}
              </tr>
            {/each}
          </tbody>
        </table>
      {/each}
    </div>
    <p class="note">{BOTH_NOTE}</p>
  </div>
</section>

<style>
  .lead { max-width: 388px; }
  .lead p { margin-top: 18px; }
  strong { color: white; }
  details { margin-top: 28px; }
  summary {
    display: inline-flex;
    align-items: center;
    gap: 10px;
    height: 42px;
    padding: 0 16px;
    border-radius: 8px;
    background: #ffffff21;
    font-size: 16px;
    font-weight: 500;
    cursor: pointer;
    transition: background 120ms;
  }
  summary::-webkit-details-marker { display: none; }
  summary:hover { background: #ffffff32; }
  summary span, button span { display: flex; transition: rotate 120ms; }
  details[open] summary span, button[aria-expanded='true'] span { rotate: 180deg; }
  details p { margin-top: 12px; }

  button, .narrow { display: none; }
  .card { padding: 24px 24px 10px; border-radius: 18px; background: var(--card); }
  .card > p { margin: 4px 0 20px; font-size: 16px; line-height: 22px; color: #bdbdbd; }
  .note { margin-top: 16px; }
  table { width: 100%; border-collapse: collapse; table-layout: fixed; }
  th, td { padding: 0; font-weight: 400; text-align: right; white-space: nowrap; }
  th:first-child { text-align: left; }
  .scene { width: 28.5%; }
  .wide .modes span {
    display: block;
    width: 218px;
    max-width: 92%;
    margin-left: auto;
    padding-bottom: 8px;
    border-bottom: 1px solid #ffffff30;
    font-size: 16px;
    font-weight: 500;
    line-height: 22px;
    text-align: center;
  }
  .wide .sides th { height: 40px; font-size: 14px; font-weight: 500; color: #bdbdbd; }
  tbody { font-size: 16px; line-height: 23px; }
  .wide tbody tr { height: 56px; border-top: 1px solid #ffffff21; }
  td { color: #aaa8a6; }
  .win { font-weight: 600; }
  .win.quanta { color: white; }
  .win.cycles { color: #ffad7c; }

  @media (max-width: 1000px) { .lead { max-width: 560px; } }
  @media (max-width: 690px) {
    .results { display: flex; flex-direction: column; gap: 24px; }
    .note { order: -1; margin: -22px 0 0; }
    .lead details { display: none; }
    button {
      display: flex;
      align-items: center;
      justify-content: space-between;
      height: 48px;
      padding: 0 16px;
      border-radius: 10px;
      background: #1d1d1f;
      font-size: 16px;
      font-weight: 500;
      transition: background 120ms;
    }
    button:hover { background: #28282b; }
    .card { display: none; padding: 18px 16px 4px; }
    .card.all { display: block; }
    .card > p { margin-bottom: 16px; font-size: 14px; }
    .wide { display: none; }
    .narrow { display: block; padding: 15px 0; border-top: 1px solid #ffffff21; }
    .narrow :is(thead, tbody, caption) { display: block; }
    .narrow tr { display: grid; grid-template-columns: 1fr 104px 104px; gap: 7px; }
    caption { margin-bottom: 8px; font-size: 17px; font-weight: 500; line-height: 24px; text-align: left; }
    .narrow thead th { font-size: 14px; font-weight: 500; line-height: 20px; color: #bdbdbd; text-align: right; }
    .narrow tbody tr { margin-top: 4px; font-size: 15px; }
    .narrow tbody th { color: #bdbdbd; }
  }
</style>

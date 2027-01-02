<script lang="ts">
  import Plus from '@lucide/svelte/icons/plus';
  import type { Qa } from './site';

  let { items }: { items: Qa[] } = $props();
</script>

<section class="split" id="faq" aria-labelledby="faq-title">
  <h2 id="faq-title">Questions <br />and answers.</h2>
  <div class="answers">
    {#each items as item (item.q)}
      <details name="faq">
        <summary>{item.q}<Plus size={22} /></summary>
        <p>{item.a}</p>
      </details>
    {/each}
  </div>
</section>

<style>
  .answers { border-top: 1px solid var(--divider); }
  details { border-bottom: 1px solid var(--divider); }
  summary {
    display: flex;
    align-items: center;
    justify-content: space-between;
    cursor: pointer;
    gap: 16px;
    min-height: 76px;
    padding-block: 16px;
    list-style: none;
    font-size: 20px;
    font-weight: 450;
    line-height: 28px;
    letter-spacing: -0.1px;
    transition: opacity 120ms;
  }
  summary::-webkit-details-marker { display: none; }
  summary:hover { opacity: 0.62; }
  summary :global(svg) { flex: none; transition: transform 150ms; }
  details[open] :global(svg) { transform: rotate(45deg); }
  p { max-width: 790px; margin-right: 38px; padding-bottom: 24px; font-size: 18px; line-height: 26px; }
  @media (max-width: 690px) { summary { font-size: 18px; line-height: 25px; } }
</style>

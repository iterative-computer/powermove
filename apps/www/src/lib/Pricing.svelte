<script lang="ts">
  import Check from '@lucide/svelte/icons/check';
  import { download } from '$lib/download.svelte';

  const plans = [
    {
      name: 'Free',
      price: '$0',
      note: 'Bring the agent you already use.',
      lead: 'Includes',
      features: [
        { title: 'Your own agent', detail: 'Use your Claude Code or Codex subscription' },
        { title: 'Tools made to order', detail: 'Ask for a panel, effect or interface, or install one' },
        { title: 'Undo for every agent edit', detail: 'Agent changes share your undo history' },
      ],
    },
    {
      name: 'Aerolite',
      price: '$9.99',
      period: 'per month',
      note: 'Built-in AI, with monthly credits.',
      lead: 'Everything in Free, plus',
      features: [
        { title: '1,000 shared AI credits a month' },
        { title: 'AI built into Powermove' },
        { title: 'Cloud speech-to-text' },
      ],
      instructions: 'To subscribe, open Settings → Account in Powermove and choose Get Aerolite.',
    },
  ];
</script>

<section id="pricing" class="split" aria-labelledby="pricing-title">
  <div class="intro">
    <h2 id="pricing-title">Built for <br /><em>agents.</em></h2>
    <p>Work with your own Claude Code or Codex subscription, or subscribe to Aerolite for AI that’s built into Powermove.</p>
    <p>Prices in US dollars. Credits reset each month and don’t roll over.</p>
  </div>
  <div class="plans">
    {#each plans as plan (plan.name)}
      <article class:aerolite={plan.name === 'Aerolite'}>
        <h3>{plan.name}</h3>
        <div class="price tabular">{plan.price}{#if plan.period} <small>{plan.period}</small>{/if}</div>
        <p>{plan.note}</p>
        <a class="pill" href={download.href} data-sveltekit-reload>Download for Mac</a>
        <h4>{plan.lead}</h4>
        <ul>
          {#each plan.features as feature (feature.title)}
            <li>
              <Check size={16} strokeWidth={2.5} />
              <div>
                {feature.title}
                {#if 'detail' in feature}<p>{feature.detail}</p>{/if}
              </div>
            </li>
          {/each}
        </ul>
        {#if plan.instructions}<p class="instructions">{plan.instructions}</p>{/if}
      </article>
    {/each}
  </div>
</section>

<style>
  .intro p { margin-top: 16px; max-width: 372px; font-size: 19px; line-height: 27px; letter-spacing: -0.1px; }
  .intro p + p { max-width: 330px; font-size: 15px; line-height: 21px; letter-spacing: normal; }
  .plans { display: grid; grid-template-columns: repeat(2, 1fr); gap: 20px; }
  article { padding: 32px; border-radius: var(--r-xl); background: var(--card); line-height: 24px; }
  .aerolite {
    --secondary-text: #465f71;
    position: relative;
    isolation: isolate;
    background: #e6f4fc;
    box-shadow: 0 10px 44px #0ea5e91a;
    overflow: hidden;
  }
  .aerolite::before {
    content: '';
    position: absolute;
    inset: 0 0 auto;
    height: 82px;
    background: url('/showcase/aerolite.png') center / cover;
    filter: invert(1) hue-rotate(180deg);
    opacity: 0.22;
    z-index: -1;
  }
  .price {
    margin: 22px 0 14px;
    font-size: 38px;
    line-height: 44px;
    font-weight: 450;
    letter-spacing: -0.4px;
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 8px;
  }
  small { color: var(--secondary-text); font-size: 17px; font-weight: 400; line-height: 21px; letter-spacing: normal; }
  .pill {
    width: 100%;
    min-height: 46px;
    margin-block: 24px;
    font-size: 16px;
  }
  .aerolite .pill { background: #08699c; font-weight: 600; }
  .aerolite .pill:hover { opacity: 0.82; }
  h4 {
    font-size: 16px;
    line-height: 22px;
    color: var(--secondary-text);
    padding-top: 20px;
    border-top: 1px solid var(--divider);
    margin-bottom: 16px;
  }
  li { display: grid; grid-template-columns: 16px 1fr; gap: 10px; line-height: 22px; font-weight: 500; }
  li + li { margin-top: 14px; }
  li :global(svg) { margin-top: 2px; }
  .aerolite li :global(svg) { color: #036799; }
  li p, .instructions { font-size: 15px; line-height: 21px; font-weight: 400; margin-top: 2px; }
  .instructions { max-width: 348px; margin-top: 26px; }
  @media (max-width: 1170px) { article { padding: 24px; } }
  @media (max-width: 1000px) { .intro p { max-width: 540px; } }
  @media (max-width: 690px) { .plans { grid-template-columns: 1fr; } }
</style>

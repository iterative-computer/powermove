<script lang="ts">
  const results = [
    {
      value: '3.6×', claim: 'faster scrubbing and export', wave: 'speed',
      tests: [
        { title: 'Live scrubbing', context: '1080p without a RAM preview', powermove: '65 fps', afterEffects: '18 fps' },
        { id: 'export', title: 'Export time', context: '1080p MP4 with 50 layers', powermove: '2.8 seconds', afterEffects: '10.2 seconds' },
      ],
    },
    {
      value: '84%', claim: 'less memory while editing', wave: 'memory',
      tests: [{ title: 'Memory use', context: 'Editing a 50-layer project', powermove: '660 MB', afterEffects: '4.10 GB' }],
    },
  ];
</script>

<section id="performance" aria-labelledby="performance-title">
  <h2 id="performance-title">Blazing <em>fast</em>.</h2>
  <div class="results">
    {#each results as result (result.value)}
      <article>
        <img class="wave" src="/showcase/wave-{result.wave}.svg" alt="" loading="lazy" />
        <p class="value">{result.value} <span>{result.claim}</span></p>
        <div class="tests">
          {#each result.tests as test (test.title)}
            <div id={test.id}>
              <h3>{test.title}</h3>
              <p>{test.context}</p>
              <p class="versus">
                <b><span class="sr">Powermove: </span>{test.powermove}</b>
                <small>vs.</small>
                <img src="/icons/after-effects-app.png" alt="After Effects:" width="20" height="20" loading="lazy" />
                {test.afterEffects}
              </p>
            </div>
          {/each}
        </div>
      </article>
    {/each}
  </div>
</section>

<style>
  #performance { margin-top: 84px; }
  .results { display: grid; grid-template-columns: 800fr 536fr; gap: 20px; margin-top: 36px; }
  article {
    position: relative;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    min-height: 380px;
    padding: 27px 34px 30px;
    border-radius: 18px;
    background: linear-gradient(165deg, #ffecd6, #fff2e6, #f5f0e9);
    overflow: hidden;
  }
  .wave { position: absolute; top: 0; right: 0; width: auto; height: 224px; max-width: none; }
  article > :not(.wave) { position: relative; }
  #performance .value { font-size: 94px; line-height: 102px; color: #211e1a; }
  .value span { display: block; margin-top: 2px; font-size: 26px; font-weight: 450; line-height: 34px; }
  .tests { display: flex; gap: 24px; padding-top: 22px; border-top: 1px solid #28190920; }
  .tests > div { flex: 1 1 auto; }
  h3 { font-size: 19px; }
  #performance .tests p { margin-top: 4px; font-size: 16px; line-height: 23px; color: #67625c; }
  #performance .tests .versus { display: flex; align-items: center; gap: 8px; margin-top: 13px; font-size: 18px; font-weight: 450; line-height: 26px; white-space: nowrap; }
  b { font-size: 20px; font-weight: 550; color: #b94108; }
  small { font-size: 15px; font-weight: 400; }
  .versus img { border-radius: 5px; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  @media (max-width: 1000px) {
    .results { grid-template-columns: 1fr; }
    article { min-height: 320px; }
  }
  @media (max-width: 690px) {
    .results { margin-top: 30px; }
    article { gap: 48px; min-height: 0; padding: 22px 22px 26px; }
    #performance .value { font-size: 72px; line-height: 80px; }
    .value span { font-size: 21px; line-height: 28px; }
    .tests { flex-direction: column; }
    .wave { height: 180px; mask-image: linear-gradient(90deg, #0002 35%, #000 85%); }
  }
</style>

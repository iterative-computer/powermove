<script lang="ts">
  import Header from '$lib/Header.svelte';
  import Hero from '$lib/Hero.svelte';
  import Footer from '$lib/Footer.svelte';
  import Features from '$lib/Features.svelte';
  import Faq from '$lib/Faq.svelte';
  import Seo from '$lib/Seo.svelte';
  import { page } from '$app/state';
  import Pricing from '$lib/Pricing.svelte';
  import QuantaIntro from '$lib/QuantaIntro.svelte';
  import Performance from '$lib/Performance.svelte';
  import { HOME_FAQ } from '$lib/faq';
  import { HOME_DESCRIPTION, HOME_TITLE, faqPage, organization, softwareApplication, website } from '$lib/site';
</script>

<Seo
  title={HOME_TITLE}
  description={HOME_DESCRIPTION}
  path="/"
  graph={[organization(), website(), softwareApplication(page.data.download), faqPage(HOME_FAQ, '/')]}
/>

<Header />

<main class="home container">
  <Hero />
  <Features />
  <QuantaIntro />
  <Performance />
  <Pricing />
  <Faq items={HOME_FAQ} />
</main>

<Footer />

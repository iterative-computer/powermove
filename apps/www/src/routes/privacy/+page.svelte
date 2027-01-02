<script lang="ts">
  import Header from '$lib/Header.svelte';
  import Footer from '$lib/Footer.svelte';
  import { GITHUB } from '$lib/links';

  const updated = 'December 31, 2026';
</script>

<svelte:head>
  <title>Privacy Policy · Powermove</title>
  <meta name="description" content="How Powermove handles your data. Short version: your projects stay on your Mac, and what you ask an agent goes to the AI provider you choose." />
  <link rel="canonical" href="https://trypowermove.com/privacy" />
</svelte:head>

<Header />

<main class="wrap legal">
  <h1>Privacy Policy</h1>
  <p class="meta">Last updated {updated}</p>

  <h2>Your projects</h2>
  <p>
    Powermove opens and edits video projects on your Mac. Your projects, media, renders, and settings are stored there, and you can use the app without an account. They leave it only when you push a project to a workspace, and for what the AI features below send.
  </p>

  <h2>Your account</h2>
  <p>
    If you make a Powermove account, we keep your email address, your name and picture if you signed in with Google, a photo if you add one, your handle if you chose one, the extensions you publish, and a list of the extensions you install from the Store. You can turn that list off in Settings › Account, which deletes it. For each sign-in we keep when it was, and the app or browser and IP address it came from. There is no password.
  </p>
  <p>
    Our servers run on Cloudflare, and our database is with Neon in the United States.
  </p>

  <h2>Workspaces</h2>
  <p>
    When you push a project to a workspace, we keep it, its earlier versions, and the media, renders, and extensions that go with it. Everyone in the workspace can open it, and so can the guests of that project. We also keep who is in a workspace, who did what there, and who was invited, with the address the invite went to.
  </p>
  <p>
    Members see the name, picture, and email address of everyone they work with. Guests see names and pictures, and the email address of whoever invited them.
  </p>
  <p>
    If your extensions sync between your Macs, we keep those extensions. For each Mac you approve, we keep its name and a key that shows it is yours.
  </p>
  <p>
    A project or workspace you delete stays for 30 days, in case it was a mistake, and then goes.
  </p>

  <h2>Review links</h2>
  <p>
    A review link shows a video to whoever has it, without an account. If you open one, we keep the name you type, what you write and draw, and whether you approve the video. We also keep that someone played it, but not who or how often. Your browser keeps a token that lets you change what you wrote, and where you stopped watching. We use your IP address to stop abuse, and it can be in our logs for a few days.
  </p>
  <p>
    Whoever sent the link and everyone in their project see your name and what you write, and so does anyone else with the link. The sender can have their AI agent read your comments. It all stays for as long as the link does, and is deleted 30 days after the sender ends the link. You can delete your own comments on the page. For anything else, ask whoever sent you the link, or write to us.
  </p>

  <h2>Email</h2>
  <p>
    <a href="https://loops.so/privacy" target="_blank" rel="noopener">Loops</a> sends our email: codes, invites, notices about your account and workspaces, and news. It gets your email address, your name if we have it, your plan, the ID of your account and what the email says.
  </p>
  <p>
    We also email news about Powermove to everyone with an account. Every one of those emails has a link to unsubscribe. Unsubscribing doesn’t stop sign-in codes, and we don’t track whether you open them.
  </p>
  <p>
    If an email to you bounces, or you mark one as spam, Loops blocks your address. When you then ask for a sign-in code, we ask Loops to send to you again. If that isn’t possible, we tell you, and you can sign in with Google or write to us.
  </p>

  <h2>AI</h2>
  <p>
    With Claude Code or Codex, your prompts and the files the agent needs go from your Mac to Anthropic or OpenAI, with your own sign-in or key. We don’t see them. Keys you enter stay in your Mac’s Keychain.
  </p>
  <p>
    When you use a model included with Aerolite, your messages and the files the agent reads for the task go through our servers to OpenAI or Anthropic. We don’t keep them, only which model ran, how much it used, and what it cost.
  </p>
  <p>
    Speech is transcribed on your Mac if you choose one of the models that run there. With Powermove Cloud, the audio goes through our servers to ElevenLabs, and we keep only its length and cost. If Transcribe Speech on Import is on, that includes the clips you import.
  </p>
  <p>
    When you import a 3D model with many parts, the names, positions, and sizes of its parts can go to your AI provider so it can group them. Choose Local only in Settings › General › 3D Models to keep that on your Mac.
  </p>
  <p>
    How each provider keeps and uses what it gets is governed by its terms:
    <a href="https://www.anthropic.com/privacy" target="_blank" rel="noopener">Anthropic</a>,
    <a href="https://openai.com/policies/privacy-policy" target="_blank" rel="noopener">OpenAI</a>,
    <a href="https://elevenlabs.io/privacy-policy" target="_blank" rel="noopener">ElevenLabs</a>.
  </p>

  <h2>Payments</h2>
  <p>
    <a href="https://stripe.com/privacy" target="_blank" rel="noopener">Stripe</a> handles payments and holds your card. We keep your plan, what you paid, and the credits you used.
  </p>

  <h2>Support</h2>
  <p>
    Our help center and its chat run on Median, which gets what you write there. If you sign in there, it also gets your name and email address, and can look up your account, plan, and billing to help you.
  </p>

  <h2>Usage and crash reports</h2>
  <p>
    Powermove sends anonymous reports about which features are used, crashes, and speed to PostHog in the United States. They never include your projects, files, names, prompts, or email address. You can turn them off in Settings › Privacy. The <a href={`${GITHUB}/blob/main/docs/telemetry.md`} target="_blank" rel="noopener">full list</a> is public. Separately, our servers report how much each included model request or transcription used and cost, under your account’s random id.
  </p>

  <h2>Deleting your account</h2>
  <p>
    Settings › Account › Delete Account… ends your plan and deletes your account, its sign-ins, and the list of your extensions, and takes you off the list for news. Workspaces only you own go with it, after the same 30 days. What you pushed to other workspaces stays there. Extensions you published stay in the Store under your handle, and Stripe keeps its records of your payments.
  </p>

  <h2>Updates</h2>
  <p>
    On launch, the app checks GitHub Releases for a newer version. This request contains your current app version and the standard information any HTTP request carries, such as your IP address. GitHub's <a href="https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement" target="_blank" rel="noopener">privacy statement</a> applies.
  </p>

  <h2>This website</h2>
  <p>
    trypowermove.com is a static site served by Cloudflare. We use <a href="https://www.cloudflare.com/web-analytics/" target="_blank" rel="noopener">Cloudflare Web Analytics</a> to count page views. It sets no cookies and does not track you across sites. Cloudflare may also log requests to operate the network. The download button links to GitHub Releases.
  </p>

  <h2>Children</h2>
  <p>Powermove is not directed at children under 13, and we do not knowingly collect information from them.</p>

  <h2>Changes</h2>
  <p>
    If we change what we do with your data, we will update this page and the date above before it ships. The source is <a href={GITHUB} target="_blank" rel="noopener">on GitHub</a>, so you can see every change.
  </p>

  <h2>Contact</h2>
  <p>Iterative Computer · <a href="mailto:hello@iterative.computer">hello@iterative.computer</a></p>
</main>

<Footer />

<style>
  .legal { max-width: 68ch; padding-block: 120px 96px; }
  .legal h1 { font-size: clamp(30px, 4vw, 44px); }
  .meta { margin-top: 12px; color: var(--tx-3); font-size: var(--fs-md); }
  .legal h2 { margin-top: 40px; font-size: var(--fs-xl); letter-spacing: -0.01em; }
  .legal p { margin-top: 12px; font-size: var(--fs-lg); line-height: 1.6; color: var(--tx-2); text-wrap: pretty; }
  .legal a { color: var(--tx); text-decoration: underline; text-decoration-color: var(--line-strong); text-underline-offset: 3px; }
  .legal a:hover { text-decoration-color: var(--tx); }
</style>

# Privacy and usage data

## Do my projects and media leave my computer?

Your projects, media and renders are stored on your computer. Powermove's usage reports never include them.

Things that do go over the internet:

- what you ask an agent, and what it needs to do the task (see below),
- part descriptions for automatic grouping when you import a 3D model with a connected AI provider,
- anonymous usage and crash reports, if sharing is on,
- signing in, billing and the Store, when you use them,
- update checks.

## What does Powermove collect?

Powermove sends anonymous usage, crash, hang and performance reports so the team can see what people use, what breaks and what is slow. This is the "Share Anonymous Usage and Crash Reports" switch in Settings › Privacy. It is on by default. The app says: "Which commands and panels you use, crashes, hangs and speed. Never your projects, files, names or prompts."

Settings › Privacy › What We Collect › Read More opens the complete list of events and properties. Nothing outside that list is sent.

## What is never sent in usage reports?

- Your projects or anything in them.
- The names of layers, files, media, compositions or projects.
- File paths.
- Prompts, or anything you or an agent wrote.
- The source or names of your own extensions.
- Your email address.

Your IP address is discarded by the server that receives the reports.

## How do I turn it off?

Open Settings › Privacy and turn off Share Anonymous Usage and Crash Reports. This stops reporting and deletes any queued reports.

On Linux, Powermove says on its first start that it shares them, with a button that opens Settings. Nothing is sent before that.

## How am I identified?

By a random install ID made on your computer. If you sign in to a Powermove Account, that ID is joined to your account's anonymous ID (never your email), so your computers count as one person.

## What does a crash or hang report contain?

- A crash: its type, and where in Powermove's own code it happened. Not the message text, and nothing from other apps.
- A hang (the app stopped responding for more than 2 seconds): roughly how long, the last command, whether playback was running, what the front window showed, the project's size as a range, and where in Powermove's own code it was stuck.

A crash is read at the next launch, from the macOS crash report or on Linux from the log Powermove wrote, and only if that session was sharing.

## Who receives the reports?

They are sent to PostHog in the US. While you're offline, Powermove keeps them on your computer (at most 200 files, 8 MB) and sends them later.

## How are 3D model parts organized?

When you import a GLB or glTF model with multiple parts, Powermove can send part and material names, parent relationships, and approximate positions and sizes to an AI provider. The organizer keeps the model file, textures and file path on your Mac.

In Settings › General › 3D Models › Organize Parts on Import, **Automatic** tries your Claude subscription with Sonnet first, then your ChatGPT subscription with GPT Terra, then Aero credits with GPT Sol. Choose **Local only** to group parts on your Mac without using a subscription or credits. This setting is independent of usage reporting.

Groups and name edits are saved on this Mac and reused for identical models. You can search by the original name, switch back to the original hierarchy or edit a selected part's name and group without changing its animation.

## What happens when I use an agent?

With GPT-6.3 Astra, Aero and Codex can request excerpts of attached recordings and imported clips. Powermove decodes the requested range on your Mac and sends the audio and sampled frames through the selected agent’s connection.

- **Aero:** your messages and what Aero reads to do the task (which can include frames it renders to check its work) go through Powermove's service to the AI provider of the model you picked (OpenAI or Anthropic). To charge credits, Powermove records which model ran and how many tokens it used.
- **Claude Code and Codex:** these talk to Anthropic or OpenAI with your own sign-in or key. They don't go through Powermove's AI service.

How each AI provider keeps and uses data is set by that provider's terms.

## What does my Powermove Account store?

Your email address, name and profile picture from Google if you used Google, your Store handle if you chose one, your installed-extensions list if Remember Installs is on, and your plan and credit usage. Billing details are held by Stripe. See "Powermove Account and signing in" for deleting your account.

## Is the privacy policy on the website current?

The privacy page on the website was written before Powermove 2, so in places it still describes the older app. This article reflects how Powermove 2 works. If you have a specific privacy question this article doesn't answer, Mallo hands it to the team. You can also email hello@iterative.computer.

## Where can I check this myself?

Powermove is open source. The full list of what it sends is in docs/telemetry.md on GitHub: https://github.com/iterative-computer/powermove/blob/main/docs/telemetry.md

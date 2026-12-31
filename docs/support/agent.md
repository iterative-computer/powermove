# The agent: Aero, Claude Code and Codex

## What can the agent do?

The agent lives in the agent panel (View › Agent). You describe what you want, and it works in your project: it can edit layers, keyframes and effects, add an effect, or build a new panel or extension. Its edits go through the same undo history as yours, so ⌘Z takes them back. Undo Extension Change rolls back an extension edit in one step.

## How do I edit one part of an agent’s design?

By default, agents create an **Agent Group** for each new timeline element, even when it has just one layer. You can ask for ungrouped layers instead. When you ask for a revision, the agent reuses the existing group. A product demo might have separate groups for the cursor, the notification and the background. When several elements play as one sequence, such as typing a word, selecting it and sending a prompt, the agent nests their groups in one Agent Group for that sequence. Each starts as one timeline row. Select it to edit the properties the agent exposed under **Group Controls** in the Inspector. Expand the row to see those controls above the original layers. Press **U** to reveal the controls without opening the child layers. Press **P** to see the group’s own position.

To make your own, select related layers, right-click and choose **Create Agent Group**. For an existing group, choose **Convert to Agent Group**. Right-click a supported property in a child’s Inspector and choose **Add to Agent Group Controls**. To remove it, right-click the exposed control and choose **Remove from Agent Group Controls**. Its value and animation stay on the original layer.

Right-click a property under **Group Controls** and choose **Reset** to restore the base value it had when it was added to the group. If the property was already animated, the base value can differ from what you saw at the playhead. Reset clears keyframes and expressions for that property only. Use **Undo** once to bring them back. For older groups without saved defaults, Powermove remembers each property’s base value just before its first edit in Group Controls.

Drag the group to move everything together. To change the pace, right-click it and choose **Stretch Agent Group**. For example, 150% turns a four-second animation into six seconds. This scales child offsets, key times and caption cues, and adjusts constant-speed media to keep the same source interval. Clips with animated speed or time remapping need separate timing edits.

## Which agents can I use?

The agent panel has three choices:

| Agent | What it is | What you need |
|---|---|---|
| **Aero** | Powermove's own agent | A Powermove Account with the Aerolite plan |
| **Claude Code** | Anthropic's coding agent, bundled with Powermove | Your own Claude sign-in or an Anthropic API key |
| **Codex** | OpenAI's coding agent, bundled with Powermove | Your own ChatGPT sign-in or an OpenAI API key |

You switch between them in the agent panel's composer.

## What is Aero?

Aero is Powermove's built-in agent. It runs on Powermove's own AI service (Powermove inference), and the Aerolite plan pays for it with 1,000 credits a month. You don't need an API key or another subscription.

Aero lets you pick a model and an effort level. The model picker lists the models Powermove offers, from OpenAI and Anthropic. Bigger models and higher effort use more credits.

Note: the plan is called Aerolite, and the agent is called Aero. There is no separate "Aero" plan for sale.

## Can the agent listen to audio and watch clips?

Yes. Every agent watches footage: it sees frames of the span in order, each with its time. To have it hear the sound itself, choose **GPT-6.3 Astra**, in Codex or in Aero. Other models get what was said and where speech, music and silence fall instead, and say so. Attach a recording or name an imported clip, then ask something like “Find the first drum hit after the speaker stops and check whether the picture cuts on it.”

- **Codex and Claude Code** watch your edit as it plays, a clip where it sits, an imported file or an attached recording, up to 48 frames and two minutes of sound a watch. With GPT-6.3 Astra in Codex, they hear the finished mix too.
- **Aero with GPT-6.3 Astra** reads source clips and attached recordings with OpenAI’s native video reader. It picks the time range, frame rate, crop and resolution, up to 16 frames and 30 seconds of sound per read. To check your edit as it plays it watches the timeline, which in Aero gives it frames and what was said, not the mix.

A brief visual event can fall between frames, so ask for a closer look around a specific time when precision matters.

## How do I connect Claude Code or Codex?

Open Settings › Providers. There are three groups:

- **Powermove Account (Aero):** your Powermove sign-in, and how many Aerolite credits are left.
- **OpenAI (Codex):** Sign in with ChatGPT, or add an API key. Used by Codex. Codex keeps one sign-in, so adding a key replaces the ChatGPT sign-in, and the other way round.
- **Anthropic (Claude Code):** Sign in with Claude, or add an API key. The key is used by Claude Code while you are signed out of Claude.

Signing in opens your browser. When you finish, Powermove shows "Signed in as" with your account.

## Does Powermove see my Claude or ChatGPT login?

Claude Code and Codex keep their own sign-ins inside Powermove's bundled copies, in Powermove's own folder. Powermove does not read, copy or share the Claude Code or Codex logins you use elsewhere on your Mac, for example in Terminal. Signing in or out inside Powermove doesn't change those.

API keys you add are kept in your Mac's Keychain.

## What uses credits?

Only Aero. Claude Code and Codex run on your own subscription or key, so their usage is billed by Anthropic or OpenAI under your account with them, not by Powermove. See "Plans and credits".

## What are the Approvals choices?

The composer has an Approvals menu that sets how much the agent may do on its own:

- **Composition only:** edit the composition. No shell, files or web.
- **Supervised:** ask before anything outside the project sandbox.
- **Auto:** Codex and Claude approve routine actions themselves.
- **Full access:** run commands and edit files anywhere without prompts.

Every new chat starts on Auto. For a tighter limit, choose Composition only or Supervised in that chat.

## Can I use my own API, Ollama, LM Studio or a local model?

Not in Powermove 2 today. The agent panel offers Aero, Claude Code and Codex. Claude Code and Codex can use an Anthropic or OpenAI API key. If you need another provider, Mallo can pass the request to the team.

## Will the agent tell me when it's done?

Yes, if you allow notifications. The first time you send a run, macOS asks whether Powermove may send notifications. You can check this in Settings › Agents › Agent Notifications. If it says "Notifications are off for Powermove in System Settings.", choose Open System Settings… to turn them on.

## Common agent messages

- "Sign in to Powermove to use Aero." Sign in from Settings › Providers or Settings › Account.
- "Your Powermove session ended. Sign in to Powermove again to use Aero." Sign in again.
- "Subscribe to Aerolite." You are on Free. Aero needs Aerolite. Or switch to Claude Code or Codex.
- "You're out of Aerolite credits and extra usage." The month's credits and your extra usage are both used up. Add more in Settings › Workspaces › Add Extra Usage…, or wait for your plan to reset. See "Plans and credits". (Earlier versions of the app say "You're out of Aerolite credits. They come back when your plan resets.")
- "Extra usage is paused while we look at a payment. Contact support." Your month's credits are used up and your extra usage is paused after a refund or dispute of an extra usage payment. Mallo hands this to the team.
- "Your Aerolite payment didn't go through, so Aero can't run." Update your card in Settings › Workspaces › Manage Billing…. See "Billing".
- "Sign in to Claude in Settings › Providers" or "Sign in to ChatGPT in Settings › Providers." Connect that agent first.
- "Powermove needs to install Claude Code first" (or Codex). Choose the Install button. This needs an internet connection.
- "The model is overloaded right now. Try again in a moment." The AI provider is busy. Wait and try again.
- "The provider's rate limit was reached. Wait a moment and try again."
- "Sign-in needs attention." Reconnect your agent account in Settings, then send your request again.
- "Agent is temporarily unavailable." Try again. With Claude Code or Codex, check whether you've reached a usage limit on that account.
- "Agent session couldn't reopen." Restart Powermove to reconnect the agent.

If an agent problem keeps happening, Mallo can file it for the team. It helps to say which agent and model you used and what you asked.

## Can the agent break my project?

Agent edits are undoable like your own. The agent can also create, change and delete files when you give it wider access, so keep backups of important work and use a narrower Approvals setting when you're unsure.

# Extensions and the Store

## What is an extension?

In Powermove, panels, effects, transitions, themes, keymaps and more are extensions on a small core. Your own extensions use the same tools as the built-in ones. An extension can be:

- built in,
- installed from the Store,
- made on your Mac, by you or by the agent.

## How do I manage my extensions?

Open Settings › Extensions. You can search, filter by type (Effects, Panels, Appearance, Layer Types, Media, Editor Tools, Other), turn any extension off and back on, and delete extensions you added. Turning off what you don't need keeps Powermove lighter.

## What is the Store?

The Store is where people share extensions. Open it from Window › Store, or Open Store in Settings › Extensions.

From the Store you can install an extension, update it when a new version is out, see its version history, and uninstall it.

Store extensions run in their own sandboxed helper process, with their own storage, apart from the editor and from each other.

## Do I need an account to use the Store?

You can browse and install without an account. A Powermove Account adds:

- **Remember Installs on This Account:** keeps a list of the extensions you install from the Store. Turning it off deletes the list.
- **Publishing:** you need to be signed in and have a handle to publish.

## How do I make my own extension?

- Ask the agent to build one. Before it goes live, Powermove checks its files, compiles it and runs a quick test, then loads it into the open windows.
- Or choose File › New › Extension…. The authoring guide is on GitHub: https://github.com/iterative-computer/powermove/blob/main/apps/native/js/v4/api-pack/EXTENSIONS.md

If an extension edit goes wrong, Undo Extension Change rolls it back in one step.

## How do I publish to the Store?

1. Sign in to your Powermove Account and choose your handle. Your handle can't be changed later.
2. Turn the extension on and make sure it runs.
3. In the Store, choose Publish… (or Publish Update… for a new version).

The first time you publish, a short browser check may ask you to confirm you are a person. Only extensions made on your Mac can be published.

## What do the publishing messages mean?

- "Sign in to publish." Sign in first.
- "Choose a handle in Settings › Accounts before you publish." Pick your handle first.
- "Turn this extension on and make sure it runs before you publish it."
- "That version is already on the Store. Choose a higher one." Raise the version number in the extension's manifest.
- "The Store found what looks like a secret in the files. Remove it and try again." Remove any API key, password or token from the extension's files.
- "The code uses a permission manifest.json doesn't declare." Add the permission to the manifest, or remove the code that needs it.
- "Someone else owns this extension on the Store." Another publisher already owns that name.
- "This extension's manifest.json isn't valid JSON. Fix it and try again."
- "This version of Powermove is too old for the Store. Update Powermove and try again."
- "Can't reach the Store. Check your connection and try again."
- "Too many requests. Wait a moment and try again."

## Can I change a Store listing's icon?

Yes. You can add an icon when you publish, and use Change Icon in your Library later. It must be a PNG or JPEG under 256 KB.

## What happens to my published extensions if I delete my account?

They stay on the Store under your handle.

## Do my Powermove 1 extensions work?

They are copied to Powermove 2 on first launch and run in a compatibility mode. Extensions you add in Powermove 1 later can be brought in from Settings › Storage › Original App › Bring In Extensions…. See "Moving from Powermove 1 to Powermove 2".

## An extension is broken or I want to report one

Turn it off in Settings › Extensions so you can keep working. Then tell Mallo which extension it is and what happens. Mallo files it for the team. If an extension looks harmful, say so, and Mallo hands it to the team.

## My export says an effect "isn't installed"

The project uses an effect from an extension this Mac doesn't have. The message names it. Install that extension, or turn the effect off, then export again. If the effect "was saved by a newer Powermove", update Powermove.

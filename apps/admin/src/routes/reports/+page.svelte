<script lang="ts">
  import type { WorkspaceReport } from '@powermove/registry/wire';
  import { enhance } from '$app/forms';
  import { time } from '$lib/format';

  let { data, form } = $props();
  let busy = $state(false);

  const submit = () => {
    busy = true;
    return async ({ update }: { update: () => Promise<void> }) => {
      await update();
      busy = false;
    };
  };
  /** Return in the reason would press the first button of the form. */
  const stay = (event: KeyboardEvent) => { if (event.key === 'Enter') event.preventDefault(); };
  /** What a report is about, from the narrowest. */
  const about = ({ review, project, workspace }: WorkspaceReport) => [
    ...(review ? [{ kind: 'review', noun: 'Review link', id: review.id, name: review.title, suspended: review.suspended, effect: 'Suspended, it opens for nobody, and its sender can’t change or end it.' }] : []),
    ...(project ? [{ kind: 'project', noun: 'Project', id: project.id, name: project.name, suspended: project.suspended, effect: 'Suspended, nobody opens it or pushes to it.' }] : []),
    { kind: 'workspace', noun: 'Workspace', id: workspace.id, name: workspace.name, suspended: workspace.suspended, effect: 'Suspended, nobody opens anything in it.' },
  ];
</script>

<svelte:head><title>Reports · Powermove Admin</title></svelte:head>

<header class="heading">
  <h1>Reports</h1>
  <p>The latest 100 by people with an account and the latest 100 by visitors of review links, five of each link at most. Nothing suspended is deleted.</p>
</header>

{#each data.items as r (r.id)}
  <section class="section">
    <h2 class="section-title">{time(r.createdAt)}</h2>
    <form class="group" method="POST" action="?/suspend" use:enhance={submit}>
      <input type="hidden" name="report" value={r.id} />
      <div class="row">
        <div class="copy">
          <b>{r.reporter ? r.reporter.email : r.review ? 'A visitor of the link' : 'A deleted account'}</b>
          <span class="wrap">{r.reason}</span>
        </div>
      </div>
      {#each about(r) as it (it.kind)}
        <div class="row">
          <div class="copy">
            <b>{it.noun} · {it.name}</b>
            <span class="wrap">{!it.id ? 'Ended.' : it.suspended ? 'Suspended.' : it.effect}{it.kind === 'workspace' && r.workspace.owners.length ? ` Owned by ${r.workspace.owners.map((o) => o.email).join(', ')}.` : ''}</span>
          </div>
          {#if it.id}
            <button class="btn" class:danger={!it.suspended} type="submit" name="what" value="{it.kind}:{it.id}:{it.suspended ? 'lift' : 'suspend'}" disabled={busy}>{it.suspended ? 'Lift' : 'Suspend'}</button>
          {/if}
        </div>
      {/each}
      <div class="row">
        <div class="copy"><b>Reason</b><span>Saved in the moderation log.</span></div>
        <input class="input" name="reason" maxlength="1000" autocomplete="off" aria-label="Reason" onkeydown={stay} />
      </div>
    </form>
    {#if form?.report === r.id && form.message}<p class="note error" role="alert">{form.message}</p>{/if}
  </section>
{:else}
  <section class="section"><div class="group"><p class="empty">Nothing reported.</p></div></section>
{/each}

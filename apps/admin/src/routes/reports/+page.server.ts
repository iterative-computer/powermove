import { fail } from '@sveltejs/kit';
import { Admin } from '@powermove/registry/wire';
import { cloud, problem } from '$lib/server/cloud';
import { requireAdmin } from '$lib/server/session';
import type { Actions, PageServerLoad } from './$types';

export const load: PageServerLoad = async (event) => {
  requireAdmin(event.locals);
  return cloud(event, '/v1/admin/workspace-reports', { schema: Admin.WorkspaceReports.Res });
};

const PATHS: Record<string, { path: string; schema: typeof Admin.SuspendReview.Res }> = {
  review: { path: 'reviews', schema: Admin.SuspendReview.Res },
  project: { path: 'projects', schema: Admin.SuspendProject.Res },
  workspace: { path: 'workspaces', schema: Admin.SuspendWorkspace.Res },
};
export const actions: Actions = {
  suspend: async (event) => {
    requireAdmin(event.locals);
    const form = await event.request.formData(), report = String(form.get('report') ?? ''), [kind = '', id = '', state] = String(form.get('what') ?? '').split(':'), what = PATHS[kind];
    if (!what || !id) return fail(400, { report, message: 'Unknown action.' });
    try {
      await cloud(event, `/v1/admin/${what.path}/${encodeURIComponent(id)}/suspension`, { method: 'POST', body: { suspended: state === 'suspend', reason: String(form.get('reason') ?? '').trim().slice(0, 1000) }, schema: what.schema });
    } catch (e) {
      const { status, message } = problem(e);
      return fail(status, { report, message });
    }
  },
};

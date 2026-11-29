import { DOWNLOAD_PATH } from '$lib/links';
import { llmsFullTxt } from '$lib/llms';
import { absolute } from '$lib/site';
import type { RequestHandler } from './$types';

export const prerender = true;

export const GET: RequestHandler = () => {
  return new Response(llmsFullTxt(absolute(DOWNLOAD_PATH)), { headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
};

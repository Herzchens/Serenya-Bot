import { summary } from '../lib/summary';

export const GET = () => new Response(summary, { headers: { 'Content-Type': 'text/markdown; charset=utf-8' } });

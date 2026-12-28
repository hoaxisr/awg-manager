import { getDiagnostics, type Diagnostics } from '$lib/api/diagnostics';
import { Tailed } from './tailed.svelte';

export const diagnostics = new Tailed<Diagnostics, Diagnostics>('diagnostics', getDiagnostics, (_, next) => next);

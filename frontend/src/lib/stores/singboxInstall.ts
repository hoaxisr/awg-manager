import { invalidateResource } from './storeRegistry';
import { writable } from 'svelte/store';
import type { SingboxInstallProgressEvent, UpdateProgressEvent } from '$lib/api/events';

/**
 * Live progress of an in-flight sing-box install or update flow. The
 * managed binary supports only one operation at a time, so we keep a
 * single nullable cell instead of a URL-keyed map (geoDownload's shape
 * leads to a UX bug where the bar disappears once the user types a
 * different URL — we deliberately avoid that here).
 *
 * On the terminal phase ('done' or 'error') we hold the final frame for
 * a short window so the UI can flash a "Готово ✓" / "Ошибка" state, then
 * clear automatically.
 */
type Snapshot = boolean | undefined | { installBusy?: boolean; progress?: SingboxInstallProgressEvent };

function ordered<T extends { operationId?: string; sequence?: number }>() {
	const store = writable<T | null>(null);
	let latest: T | null = null;
	const retired = new Set<string>();
	let hidden = false;
	function hide() {
		hidden = true;
		store.set(null);
	}
	function set(frame: T | null) {
		const id = frame?.operationId;
		if (id && retired.has(id)) return false;
		if (id && id === latest?.operationId) {
			const diff = (frame?.sequence ?? 0) - (latest?.sequence ?? 0);
			if (diff < 0 || (!hidden && !diff)) return false;
		}
		hidden = false;
		if (latest?.operationId && latest.operationId !== id) {
			retired.add(latest.operationId);
			if (retired.size > 64) retired.delete(retired.values().next().value!);
		}
		latest = frame;
		store.set(frame);
		return true;
	}
	return { subscribe: store.subscribe, set, hide, current: () => latest };
}

function createSingboxInstallStore() {
	const store = ordered<SingboxInstallProgressEvent>();
	let revision = 0;
	let probe: (() => Promise<Snapshot>) | undefined;
	let timer: ReturnType<typeof setTimeout> | undefined;
	let current: SingboxInstallProgressEvent | null = null;
	let failures = 0;
	let waiting: SingboxInstallProgressEvent | undefined;
	let verifying = false;
	let instance: string | undefined;
	let generation = 0;
	async function verifyChange() {
		if (verifying || !probe) return;
		const token = generation;
		verifying = true;
		try {
			while (waiting && token === generation) {
				const candidate = waiting;
				waiting = undefined;
				await reconcile(false, candidate);
			}
		} finally {
			if (token === generation) verifying = false;
		}
	}
	function reset() {
		revision++;
		clearTimeout(timer);
		current = null;
		failures = 0;
		store.set(null);
	}
	function schedule(delay: number) {
		clearTimeout(timer);
		timer = setTimeout(() => (probe ? void reconcile(true) : reset()), delay);
	}
	async function reconcile(expired: boolean, candidate?: SingboxInstallProgressEvent) {
		const rev = ++revision;
		let result: Snapshot;
		try {
			result = await probe?.();
		} catch {
			result = undefined;
		}
		if (rev !== revision) return;
		const busy = typeof result === 'object' ? result?.installBusy : result;
		if (busy === false) {
			if (current || candidate) invalidateResource('singbox.status');
			return reset();
		}
		if (busy && typeof result === 'object' && !result.progress && !current) {
			schedule(3000);
			return;
		}
		if (typeof result === 'object' && result?.progress) {
			const snapshot = result.progress;
			const newest =
				candidate &&
				candidate.operationId === snapshot.operationId &&
				(candidate.sequence ?? 0) > (snapshot.sequence ?? 0)
					? candidate
					: snapshot;
			if (accept(newest)) return;
		}
		if (candidate && (busy === undefined || typeof result !== 'object' || !result?.progress)) schedule(3000);
		if (!expired) return;
		if (!probe || (busy === undefined && ++failures >= 3)) {
			// Absence of a response is not a terminal event.
			current = null;
			store.hide();
			if (probe) schedule(30_000);
			return;
		}
		if (busy) failures = 0;
		schedule(30_000);
	}
	function ingest(ev: SingboxInstallProgressEvent) {
		const active = store.current();
		if (
			active?.operationId &&
			active.operationId === ev.operationId &&
			(active.phase === 'done' || active.phase === 'error')
		)
			return false;
		// Do not retire a confirmed operation until a snapshot authorizes a different ID.
		if (
			probe &&
			((active?.operationId && active.operationId !== ev.operationId) ||
				(!active && ev.operationId && (ev.phase === 'done' || ev.phase === 'error')))
		) {
			if (!ev.operationId) return false;
			if (!waiting || waiting.operationId !== ev.operationId || (waiting.sequence ?? 0) < (ev.sequence ?? 0))
				waiting = ev;
			void verifyChange();
			return false;
		}
		return accept(ev);
	}
	function accept(ev: SingboxInstallProgressEvent) {
		const previous = store.current();
		if (
			previous?.operationId &&
			previous.operationId === ev.operationId &&
			(previous.phase === 'done' || previous.phase === 'error')
		)
			return false;
		if (!store.set(ev)) return false;
		current = ev;
		revision++;
		failures = 0;
		clearTimeout(timer);
		if (ev.phase === 'done' || ev.phase === 'error') {
			// The HTTP response only reaches the initiating tab. Refresh
			// observers too, including installs started by the scheduler.
			invalidateResource('singbox.status');
			timer = setTimeout(() => {
				// Expiring A must not invalidate an in-flight snapshot for B.
				if (verifying) {
					current = null;
					store.hide();
				} else reset();
				invalidateResource('singbox.status');
			}, 2000);
		} else {
			const delay = ev.retryUntil ? ev.retryUntil - Date.now() : (ev.retryDelayMs ?? 0);
			schedule(150_000 + (ev.phase === 'retry' ? Math.min(10_800_000, Math.max(0, delay)) : 0));
		}
		return true;
	}
	return {
		subscribe: store.subscribe,
		onConnect(check: () => Promise<Snapshot>, id?: string) {
			if (id && instance && id !== instance) reset();
			instance = id;
			generation++;
			waiting = undefined;
			verifying = false;
			probe = check;
			void reconcile(current === null);
		},
		ingest,
		disconnect() {
			generation++;
			waiting = undefined;
			verifying = false;
			probe = undefined;
			revision++;
			clearTimeout(timer);
			current = null;
			failures = 0;
			store.hide();
		},
		clear() {
			generation++;
			waiting = undefined;
			verifying = false;
			probe = undefined;
			reset();
		},
	};
}

type UpdateStatus = { progress?: UpdateProgressEvent; upgrading?: boolean };
function createUpdateProgress() {
	const frames = ordered<UpdateProgressEvent>();
	let revision = 0;
	let request = 0;
	let instance: string | undefined;
	let check: (() => Promise<UpdateStatus>) | undefined;
	const busy = writable<boolean | undefined>(undefined);
	let pending = false;
	let connection = 0;
	let again = false;
	let detached = false;
	function set(frame: UpdateProgressEvent | null) {
		if (!frames.set(frame)) return false;
		detached = false;
		busy.set(frame ? frame.phase !== 'error' : undefined);
		revision++;
		return true;
	}
	function begin() {
		const at = revision;
		const token = ++request;
		return (status: UpdateStatus) => {
			if (at !== revision || token !== request) return false;
			if (status.progress) {
				const active = frames.current();
				if (
					!set(status.progress) &&
					(active?.operationId !== status.progress.operationId || active?.sequence !== status.progress.sequence)
				)
					return false;
				if (status.upgrading) busy.set(true);
			} else if (status.upgrading) {
				frames.hide();
				detached = true;
				busy.set(true);
				revision++;
			} else {
				set(null);
				busy.set(false);
			}
			return true;
		};
	}
	async function refresh() {
		if (!check) return;
		if (pending) {
			again = true;
			return;
		}
		const session = connection;
		pending = true;
		const accept = begin();
		try {
			accept(await check());
		} catch {
			/* preserve last known operation */
		} finally {
			if (session === connection) pending = false;
			if (session === connection && again) {
				again = false;
				void refresh();
			}
		}
	}
	return {
		subscribe: frames.subscribe,
		busy: { subscribe: busy.subscribe },
		conflict() {
			detached = true;
			revision++;
			frames.hide();
			busy.set(true);
		},
		set,
		begin,
		refresh,
		connect(id: string | undefined, probe: () => Promise<UpdateStatus>) {
			revision++;
			connection++;
			pending = false;
			again = false;
			if (id && instance && id !== instance) {
				set(null);
				busy.set(true);
			}
			instance = id;
			check = probe;
			void refresh();
		},
		disconnect() {
			revision++;
			connection++;
			pending = false;
			check = undefined;
			again = false;
			frames.hide();
		},
		ingest(frame: UpdateProgressEvent) {
			if (detached) {
				void refresh();
				return;
			}
			const active = frames.current();
			if (active?.operationId && active.operationId !== frame.operationId && check) {
				if (frame.phase !== 'error') {
					revision++;
					busy.set(true);
				}
				void refresh();
				return;
			}
			set(frame);
		},
	};
}
export const updateProgress = createUpdateProgress();
export const singboxInstallProgress = createSingboxInstallStore();

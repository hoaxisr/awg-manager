import { writable } from 'svelte/store';

export const fircMigrationModalOpen = writable<boolean>(false);
export const fircMigrationAppliedNonce = writable<number>(0);

export function notifyFircMigrationApplied(): void {
	fircMigrationAppliedNonce.update((n) => n + 1);
}

export function openFircMigrationModal(): void {
	fircMigrationModalOpen.set(true);
}

export function closeFircMigrationModal(): void {
	fircMigrationModalOpen.set(false);
}

<!-- Почему компонент не работает и что с ним можно сделать. Действия присылает ядро. -->
<script lang="ts">
	import type { CatalogEntry, KeepSettings, ModuleRow } from '$lib/api/coreModules';
	import { m } from '$lib/i18n';
	import { SaveError } from '$lib/components/layout';
	import { Modal } from '$lib/components/ui';
	import ComponentActions from './ComponentActions.svelte';
	import ComponentReason from './ComponentReason.svelte';
	import type { TableRow } from './view';

	interface Props {
		row: ModuleRow;
		/** Та же строка таблицы: название и состояние на языке панели. */
		shown: TableRow;
		/** См. `ComponentActions`. */
		entry?: CatalogEntry;
		busy: boolean;
		/** Идёт операция над любым компонентом. */
		operating: boolean;
		/** Отказ последнего действия. */
		error: unknown;
		/** Совет к отказу. */
		note?: string;
		onaction: (action: string, settings: KeepSettings) => void;
		onclose: () => void;
		/** См. `ComponentActions`. */
		fromFile?: (file: File) => void;
	}

	let { row, shown, entry, busy, operating, error, note, onaction, onclose, fromFile }: Props = $props();
</script>

<Modal open title={shown.title} size="lg" {onclose}>
	<p class="status">{shown.status}</p>
	<ComponentReason {row} status={shown.status} />
	<div class="error"><SaveError title={m.failure_not_done()} {error} {note} /></div>
	<div class="actions">
		<ComponentActions {row} title={shown.title} {busy} {operating} {entry} {onaction} {fromFile} />
	</div>
</Modal>

<style>
	.status {
		margin: 0;
	}

	.error:not(:empty) {
		margin-top: 12px;
	}

	/* Снизу вместе с отступом окна — как по бокам: футера у окна нет. */
	.actions:not(:empty) {
		padding-bottom: 8px;
	}
</style>

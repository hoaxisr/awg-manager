<!-- Кнопки действий компонента и подтверждения необратимых. Действия присылает ядро. -->
<script lang="ts" module>
	import { installModule, moduleAction, uninstallModule, type KeepSettings } from '$lib/api/coreModules';

	/** Отправить ядру действие из `row.actions`. */
	export function runAction(name: string, action: string, settings: KeepSettings): Promise<void> {
		if (action === 'install') return installModule(name);
		if (action === 'uninstall') return uninstallModule(name, settings);
		return moduleAction(name, action as 'start' | 'stop' | 'reset');
	}
</script>

<script lang="ts">
	import type { CatalogEntry, ModuleRow } from '$lib/api/coreModules';
	import { m } from '$lib/i18n';
	import { Button, Checkbox, ConfirmModal, FileLink } from '$lib/components/ui';
	import { ARCHIVE_ACCEPT } from './thirdPartyUpload.svelte';
	import { olderOf } from './versions';
	import { actionLabel } from './view';

	interface Props {
		row: ModuleRow;
		/** Название на языке панели. */
		title: string;
		busy: boolean;
		/** Идёт операция: ставить и удалять ядро откажется — операция у него одна на всех. Остальное — по `row.actions`. */
		operating: boolean;
		/** Главная кнопка на странице — «Установить»/«Обновить», иначе «Запустить»; в окне главной нет. */
		page?: boolean;
		/** Запись списка: по ней видно, что стоит новее и переустановка понизит версию. */
		entry?: CatalogEntry;
		onaction: (action: string, settings: KeepSettings) => void;
		/** У стороннего нет ссылки: «Обновить» заменяет выбор файла. */
		fromFile?: (file: File) => void;
	}

	let { row, title, busy, operating, page = false, entry, onaction, fromFile }: Props = $props();

	/** Необратимое действие или понижение версии ждёт подтверждения. */
	let asking = $state<'reset' | 'uninstall' | 'install' | null>(null);
	let withSettings = $state(false);
	const older = $derived(olderOf(row, entry));

	const actions = $derived(
		row.actions.flatMap((id) => {
			const label = actionLabel(id, row);
			return label === null ? [] : [{ id, label }];
		}),
	);
	const main = $derived(page ? ['start', 'install'].find((id) => row.actions.includes(id)) : undefined);

	const ordered = $derived(actions.toSorted((a, b) => Number(b.id === main) - Number(a.id === main)));

	function act(id: string): void {
		if (id === 'reset' || id === 'uninstall' || (id === 'install' && older)) {
			withSettings = false;
			asking = id;
		} else onaction(id, 'keep');
	}

	function confirmed(): void {
		if (asking === null) return;
		onaction(asking, withSettings ? 'delete' : 'keep');
		asking = null;
	}
</script>

{#if actions.length}
	<!-- На странице — как у других разделов: одна кнопка, прочее ссылками; в окне — кнопки. -->
	<div class={page ? 'kv-links' : 'kv-actions'}>
		{#each ordered as { id, label } (id)}
			{@const off = busy || (operating && (id === 'install' || id === 'uninstall'))}
			{@const link = page && id !== main}
			{@const variant = link
				? id === 'uninstall' ? 'link-danger' : 'link'
				: page ? 'primary' : id === 'uninstall' ? 'outline-danger' : 'secondary'}
			{@const size = link ? 'sm' : 'md'}
			{#if id === 'install' && fromFile}
				<FileLink {variant} {size} disabled={off} label={m.components_update_file()} accept={ARCHIVE_ACCEPT} testId="component-update-file" onpick={fromFile} />
			{:else}
				<Button {variant} {size} disabled={off} onclick={() => act(id)}>{label}</Button>
			{/if}
		{/each}
	</div>
{/if}

<ConfirmModal
	open={asking === 'reset'}
	title={m.components_reset_title({ name: title })}
	message={m.components_reset_message()}
	confirmLabel={m.components_action_reset()}
	onConfirm={confirmed}
	onClose={() => (asking = null)}
/>
<ConfirmModal
	open={asking === 'install' && older !== null}
	title={m.components_older_title({ name: title })}
	message={m.components_older_message({ now: row.version ?? '', next: older ?? '' })}
	confirmLabel={m.components_action_reinstall()}
	variant="primary"
	onConfirm={confirmed}
	onClose={() => (asking = null)}
/>
<ConfirmModal
	open={asking === 'uninstall'}
	title={m.components_uninstall_title({ name: title })}
	message={row.hookless ? m.components_uninstall_hookless() : ''}
	onConfirm={confirmed}
	onClose={() => (asking = null)}
>
	<Checkbox label={m.components_with_settings()} checked={withSettings} onchange={(on) => (withSettings = on)} />
	<p class="kept">{withSettings ? m.components_own_settings_deleted() : m.components_own_settings_kept()}</p>
</ConfirmModal>

<style>
	/* Снизу вместе с отступом окна и карточки — как по бокам: футера у них нет. */
	.kv-actions,
	.kv-links {
		margin-top: 16px;
	}

	.kept {
		margin: 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	@media (max-width: 640px) {
		.kv-actions > :global(.btn) {
			flex: 1 1 auto;
		}
	}
</style>

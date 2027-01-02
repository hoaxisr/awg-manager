<!-- Раздел «AWG Manager»: установленная версия, что вышло, проверка, канал и туннель загрузок. -->
<script lang="ts">
	import type { Operation } from '$lib/api/coreModules';
	import { putUpdateSettings, type CoreUpdate } from '$lib/api/coreUpdate';
	import { LoadError, LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Dropdown, KvRow } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { coreUpdate } from '$lib/stores/coreUpdate';
	import { tunnels } from '$lib/stores/tunnels';
	import { capitalize } from '$lib/utils/format';
	import { Request } from '$lib/utils/request.svelte';
	import CoreInstall from './CoreInstall.svelte';

	interface Props {
		/** Что сейчас делают с компонентами (`catalog.operation.kind`). */
		operation?: Operation['kind'];
		/** Список компонентов не получен: проверить ещё раз можно только здесь. */
		unlisted?: boolean;
	}

	let { operation, unlisted = false }: Props = $props();

	const u = $derived($coreUpdate.data);
	// Пустое значение — «Напрямую»: id туннеля пустым не бывает.
	const viaOptions = $derived.by(() => {
		const list = $tunnels.data;
		const options = [{ value: '', label: m.update_via_direct() }, ...(list ?? []).map((t) => ({ value: t.id, label: t.name }))];
		const via = u?.via;
		// «Удалён» — только по прочитанному списку.
		if (via && list && !list.some((t) => t.id === via)) options.push({ value: via, label: m.update_via_gone() });
		return options;
	});

	const saves = new Request();

	function save(body: Pick<CoreUpdate, 'channel' | 'via'>): void {
		void saves.run(async () => {
			await putUpdateSettings(body);
			await coreUpdate.refetch();
		});
	}
</script>

<section class="kv-section" id="core">
	<h2 class="kv-title">AWG Manager</h2>
	<p class="kv-desc">{m.update_desc()}</p>

	<!-- Посреди установки ядро пропадает само: ход важнее отказа перечитать. -->
	{#if $coreUpdate.error && !u?.operation}
		<LoadError title={m.update_load_failed()} error={$coreUpdate.error} onretry={() => coreUpdate.refetch()} />
	{/if}

	{#if u}
		<KvRow label={m.update_installed()} value={u.current} />
		<CoreInstall {u} {operation} {unlisted} />
		<div class="fields">
			<Dropdown
				label={m.update_channel()}
				value={u.channel ?? undefined}
				placeholder={m.update_channel_custom()}
				hint={u.channel ? m.update_channel_hint() : m.update_channel_custom_hint()}
				options={[
					{ value: 'stable', label: m.update_channel_stable() },
					{ value: 'beta', label: m.update_channel_beta() },
				]}
				disabled={saves.busy}
				fullWidth
				onchange={(channel) => save({ channel, via: u.via })}
			/>
			<Dropdown
				label={m.update_via()}
				value={u.via ?? ''}
				placeholder="…"
				options={viaOptions}
				hint={m.update_via_hint()}
				error={u.viaDown && capitalize(u.viaDown)}
				disabled={saves.busy}
				fullWidth
				onchange={(via) => save({ channel: u.channel, via: via || null })}
			/>
		</div>
		<SaveError error={saves.error} />
	{:else if !$coreUpdate.error}
		<LoadingSpinner />
	{/if}
</section>

<style>
	/* Сюда ведёт «Нужен AWG Manager»: заголовок не прячется под шапку. */
	section {
		scroll-margin-top: calc(var(--app-header-height) + 16px);
	}

	.fields {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-start;
		gap: 20px;
		margin-top: 26px;
	}

	.fields > :global(.field) {
		flex: 1 1 280px;
		max-width: 350px;
		min-width: 0;
	}
</style>

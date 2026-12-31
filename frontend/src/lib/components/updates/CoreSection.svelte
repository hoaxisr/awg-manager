<!-- Раздел «AWG Manager»: установленная версия, что вышло, проверка, канал и туннель загрузок. -->
<script lang="ts">
	import { checkUpdate, putUpdateSettings, type CoreUpdate } from '$lib/api/coreUpdate';
	import { LoadError, LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Badge, Button, Dropdown, KvRow } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { coreUpdate } from '$lib/stores/coreUpdate';
	import { tunnels } from '$lib/stores/tunnels';
	import { capitalize, formatBytes, formatRelativeTime } from '$lib/utils/format';
	import { Request } from '$lib/utils/request.svelte';
	import { serverNow } from '$lib/utils/serverClock';
	import { updateRow } from './coreView';

	const u = $derived($coreUpdate.data);
	const row = $derived(
		u &&
			updateRow(u, {
				size: (bytes) => formatBytes(bytes, 1),
				ago: (sec) => formatRelativeTime(new Date(sec * 1000), serverNow()),
			}),
	);

	// Пустое значение — «Напрямую»: id туннеля пустым не бывает.
	const viaOptions = $derived.by(() => {
		const list = $tunnels.data;
		const options = [{ value: '', label: m.update_via_direct() }, ...(list ?? []).map((t) => ({ value: t.id, label: t.name }))];
		const via = u?.via;
		// «Удалён» — только по прочитанному списку.
		if (via && list && !list.some((t) => t.id === via)) options.push({ value: via, label: m.update_via_gone() });
		return options;
	});

	const checks = new Request();
	const saves = new Request();

	function check(): void {
		void checks.run(() => checkUpdate());
	}

	function save(body: Pick<CoreUpdate, 'channel' | 'via'>): void {
		void saves.run(async () => {
			await putUpdateSettings(body);
			await coreUpdate.refetch();
		});
	}
</script>

<section class="kv-section">
	<h2 class="kv-title">AWG Manager</h2>
	<p class="kv-desc">{m.update_desc()}</p>

	{#if $coreUpdate.error}
		<LoadError title={m.update_load_failed()} error={$coreUpdate.error} onretry={() => coreUpdate.refetch()} />
	{/if}

	{#if u && row}
		<KvRow label={m.update_installed()} value={u.current} />
		<KvRow label={m.update_row()}>
			{#if row.state === 'checking'}<LoadingSpinner size="sm" />{/if}
			{#if row.badge}<Badge state={row.badge.tone}>{row.badge.text}</Badge>{/if}
			<span>{row.text}</span>
			{#if row.link}
				<a class="kv-link" href={row.link} target="_blank" rel="noopener noreferrer">{m.update_whats_new()}</a>
			{/if}
		</KvRow>
		<div class="kv-actions">
			<Button variant="secondary" size="md" loading={checks.busy} disabled={u.checking} onclick={check}>
				{m.update_check()}
			</Button>
		</div>
		<SaveError title={m.failure_not_done()} error={checks.error} />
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

	a {
		white-space: nowrap;
	}
</style>

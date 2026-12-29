<!-- Пакет firc не установлен или не подходит: вместо страницы. -->
<script lang="ts">
	import { Button } from '$lib/components/ui';
	import RouterCommand from '$lib/components/ui/RouterCommand.svelte';
	import { m } from '$lib/i18n';
	import type { FircStatus } from './api';
	import { opText } from './statusView';

	interface Props {
		status: FircStatus;
		busy: boolean;
		onaction: (kind: 'install' | 'upgrade') => void;
	}

	let { status: s, busy, onaction }: Props = $props();

	const absent = $derived(s.state === 'absent');
	/** Версия есть только у «ниже минимальной». */
	const old = $derived(!absent && s.version !== undefined);
	const title = $derived(
		absent ? m.m_firc_absent_title() : old ? m.m_firc_outdated_title() : m.m_firc_unsupported_title(),
	);
</script>

<div class="kv-plate">
	<b>{title}</b>
	<span>{absent ? m.m_firc_absent_text() : m.m_firc_outdated_text({ min: s.minVersion })}</span>
	{#if s.op.busy}
		<span role="status">{opText(s.op)}</span>
	{:else if absent}
		<div>
			<Button size="md" variant="primary" loading={busy} onclick={() => onaction('install')}>{m.m_firc_install()}</Button>
		</div>
	{:else if old && s.owner === 'awgm'}
		<div>
			<Button size="md" variant="primary" loading={busy} onclick={() => onaction('upgrade')}>{m.m_firc_upgrade()}</Button>
		</div>
	{:else}
		<!-- Отдельную службу и `fircd` без пакета панель не обновляет (B32). -->
		{#if s.owner === 'user'}<span>{m.m_firc_own_title()}</span>{/if}
		<span>{m.m_firc_upgrade_how()}</span>
		<RouterCommand command="opkg update && opkg upgrade firc" />
	{/if}
	{#if s.reason}
		<details>
			<summary>{m.failure_details()}</summary>
			{s.reason}
		</details>
	{/if}
</div>

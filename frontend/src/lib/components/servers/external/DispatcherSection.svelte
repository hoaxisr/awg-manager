<script lang="ts">
	// Раздел «Домены внешнего доступа» (CDN-диспетчер): состояние порта,
	// сводка и «Настроить» — окно с узлами и действием для неизвестных доменов.
	// Конфиг приходит со страницы (IngressData), после записи она перечитывает его.
	import { m } from '$lib/i18n';
	import { LoadError } from '$lib/components/layout';
	import { Badge } from '$lib/components/ui';
	import type { CDNDispatcherConfig } from '$lib/types';
	import { EXTERNAL_ACCESS_LABELS } from '../external-access/connectionLabels';
	import DispatcherEditor from './DispatcherEditor.svelte';
	import { dispatcherPort } from './dispatcherModel';

	interface Props {
		config: CDNDispatcherConfig;
		/** Запись прошла — перечитать конфиг. */
		onsaved: () => void;
		/** «Обновить»: состояние порта меняется без событий (падение, bind) — перечитать вручную. */
		onrefresh: () => void;
		/** Последнее чтение не удалось (данные выше — прежние). */
		error?: string;
	}

	let { config, onsaved, onrefresh, error = '' }: Props = $props();

	const port = $derived(dispatcherPort(config.listen_addr));
	const running = $derived(Boolean(config.running));
	let editorOpen = $state(false);
</script>

<section class="kv-section" id="dispatcher">
	<h2 class="kv-title disp-head">
		{EXTERNAL_ACCESS_LABELS.dispatcherRailTitle}
		<span data-testid="dispatcher-status-badge">
			<Badge state={running ? 'ok' : 'off'}>
				{running ? m.servers_dispatcher_status_running({ port }) : m.servers_dispatcher_status_stopped({ port })}
			</Badge>
		</span>
	</h2>
	<p class="kv-desc">{m.servers_cdn_subtitle()}</p>
	<p class="kv-desc" data-testid="dispatcher-status-note">
		{running ? m.servers_dispatcher_running_hint({ port }) : m.servers_dispatcher_stopped_hint({ port })}
	</p>
	{#if error}
		<LoadError title={m.servers_ext_dispatcher_load_error()} {error} onretry={onrefresh} />
	{/if}
	<div class="kv-row">
		<span class="kv-label">{m.servers_ext_dispatcher_port()}</span>
		<span class="kv-value kv-mono">{port}</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_ext_dispatcher_domains()}</span>
		<span class="kv-value">{(config.routes ?? []).length}</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_ext_dispatcher_default_action()}</span>
		<span class="kv-value">
			{config.default_action === 'reject' ? m.servers_cdn_default_action_reject() : m.servers_cdn_default_action_404()}
		</span>
	</div>
	<div class="kv-links">
		<button type="button" class="kv-link" onclick={() => (editorOpen = true)}>{m.servers_ext_dispatcher_configure()}</button>
		<button type="button" class="kv-link" onclick={onrefresh}>{m.common_refresh()}</button>
	</div>
</section>

{#if editorOpen}
	<DispatcherEditor {config} onclose={() => (editorOpen = false)} {onsaved} />
{/if}

<style>
	.disp-head {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 10px;
		margin-bottom: 8px;
	}
</style>

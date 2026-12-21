<script lang="ts">
	// Окно узла диспетчера: домен, описание, какие сервисы проксировать и
	// включён ли узел. Пишет в черновик окна доменов — запись на роутер там.
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, EditorShell, Input, Toggle } from '$lib/components/ui';
	import type { CDNRouteRule } from '$lib/types';
	import { domainError, type DomainError } from './dispatcherModel';

	interface Props {
		/** Править этот узел; null — новый. */
		route: CDNRouteRule | null;
		/** Домены остальных узлов (нижний регистр): повтор запрещён. */
		taken: string[];
		xrayPathPrefix: string;
		onclose: () => void;
		onsave: (route: CDNRouteRule) => void;
	}

	let { route, taken, xrayPathPrefix, onclose, onsave }: Props = $props();

	const opened: CDNRouteRule = untrack(
		() =>
			route ?? {
				id: 'route-' + Date.now(),
				domain: '',
				description: '',
				route_xray: true,
				route_telegram: true,
				enabled: true,
			},
	);
	const isNew = untrack(() => route === null);
	let draft = $state<CDNRouteRule>({ ...opened });
	let error = $state<DomainError>('');

	const dirty = $derived(JSON.stringify(draft) !== JSON.stringify(opened));

	const errorText = $derived.by(() => {
		if (error === 'empty') return m.servers_cdn_domain_error_empty();
		if (error === 'fqdn') return m.servers_cdn_domain_error_fqdn();
		if (error === 'format') return m.servers_cdn_domain_error_format();
		if (error === 'duplicate') return m.servers_cdn_domain_error_duplicate();
		return '';
	});

	function save(): void {
		// Домен не меняли — повтор уже был на роутере до нас, правку узла не держим.
		const sameDomain = !isNew && draft.domain.trim().toLowerCase() === opened.domain.trim().toLowerCase();
		error = domainError(draft.domain, sameDomain ? [] : taken);
		if (error) return;
		onsave({ ...draft, domain: draft.domain.trim().toLowerCase() });
	}
</script>

<EditorShell
	title={isNew ? m.servers_cdn_modal_add_title() : m.servers_cdn_modal_edit_title()}
	description={m.servers_cdn_field_domain_hint()}
	{dirty}
	{onclose}
>
	<Input
		label={m.servers_cdn_field_domain()}
		placeholder={m.servers_cdn_field_domain_placeholder()}
		spellcheck={false}
		required
		error={errorText || undefined}
		fullWidth
		bind:value={draft.domain}
		oninput={() => (error = '')}
	/>
	<Input
		label={m.servers_cdn_field_description()}
		placeholder={m.servers_cdn_field_description_placeholder()}
		fullWidth
		bind:value={draft.description}
	/>
	<h3 class="editor-group-title">{m.servers_cdn_field_services()}</h3>
	<Toggle
		size="sm"
		spinner="none"
		label="{m.servers_cdn_proxy_word()} VLESS (XHTTP) · {xrayPathPrefix}/*"
		checked={draft.route_xray}
		onchange={(on) => (draft.route_xray = on)}
	/>
	<Toggle
		size="sm"
		spinner="none"
		label="{m.servers_cdn_proxy_word()} {m.servers_cdn_tg_proxy()} {m.servers_cdn_tg_paths_hint()}"
		checked={draft.route_telegram}
		onchange={(on) => (draft.route_telegram = on)}
	/>
	<Toggle size="sm" spinner="none" label={m.servers_cdn_field_enabled()} checked={draft.enabled} onchange={(on) => (draft.enabled = on)} />

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={save}>{isNew ? m.common_add() : m.common_apply()}</Button>
		<Button variant="ghost" onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

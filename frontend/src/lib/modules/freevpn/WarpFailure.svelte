<!-- Операция кончилась не удачей: отказ или неизвестный исход. -->
<script lang="ts">
	import { X } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Button, IconButton } from '$lib/components/ui';
	import { cityName, cityVia } from './places';
	import type { Failure } from './view';
	import WarpBox from './WarpBox.svelte';
	import WarpReason from './WarpReason.svelte';

	interface Props {
		failure: Failure;
		/** Подключение, у которого меняли сервер; пусто — цело ли оно, неизвестно. */
		name: string;
		/** Аккаунт есть: повтор заново его не заводит. */
		accountSaved: boolean;
		busy: boolean;
		/** Под блоком есть что показать — его можно закрыть. */
		dismissible: boolean;
		locale: string;
		onretry: () => void;
		onfallback: () => void;
		ondismiss: () => void;
	}

	let { failure, name, accountSaved, busy, dismissible, locale, onretry, onfallback, ondismiss }: Props = $props();

	const unknown = $derived(failure.outcome === 'unknown');
	const swap = $derived(failure.targetId !== '');
	const noServer = $derived(failure.code === 'freevpn.no_working_attempt');
	// Отказ после записи — уже не о самом подключении: оно есть.
	const refused = $derived(failure.code === 'freevpn.router_refused' && !failure.written);
	const hit = $derived(unknown ? null : failure.fallback);

	const title = $derived.by(() => {
		if (unknown) return m.m_freevpn_unknown_title();
		if (refused) return swap ? m.m_freevpn_fail_swap_refused() : m.m_freevpn_fail_create_refused();
		if (swap) return noServer ? m.m_freevpn_fail_swap_no_server() : m.m_freevpn_fail_swap();
		return noServer ? m.m_freevpn_fail_no_server() : m.m_freevpn_fail_get();
	});
	const details = $derived.by(() => {
		if (unknown) return [failure.text];
		const parts: string[] = [];
		if (hit) {
			const city = cityName(hit.colo, locale) || hit.colo || hit.endpoint;
			parts.push(m.m_freevpn_fallback_only({ city }));
		} else if (!noServer && failure.text) {
			parts.push(failure.text);
		}
		// Записанный туннель виден ниже, и он уже на новом сервере.
		if (failure.written) return parts;
		if (swap) {
			if (name) parts.push(m.m_freevpn_fail_swap_kept({ name }));
		} else if (accountSaved && failure.code !== 'freevpn.invalid_input') parts.push(m.m_freevpn_fail_account_kept());
		return parts;
	});
	const fallbackText = $derived.by(() => {
		if (!hit) return '';
		const city = cityVia(hit.colo, locale);
		return city ? m.m_freevpn_fallback_connect({ city, ms: hit.pingMs }) : m.m_freevpn_fallback_connect_this({ ms: hit.pingMs });
	});
	const searching = $derived(failure.stage === 'search' || failure.stage === 'masking');
</script>

<WarpBox>
	<div class="text" role="alert">
		<b>{title}</b>
		{#if details.length > 0 || failure.reason}
			<div class="why"><WarpReason text={details.join(' ')} reason={failure.reason} /></div>
		{/if}
	</div>
	{#if !unknown}
		<Button variant={failure.final ? 'secondary' : 'primary'} size="md" loading={busy} onclick={onretry}>
			{searching ? m.m_freevpn_retry_search() : m.common_retry()}
		</Button>
	{/if}
	{#if hit}
		<button type="button" class="kv-link" disabled={busy} onclick={onfallback}>{fallbackText}</button>
	{/if}
	{#if dismissible}
		<span class="close">
			<IconButton ariaLabel={m.common_close()} onclick={ondismiss}><X size={16} aria-hidden="true" /></IconButton>
		</span>
	{/if}
</WarpBox>

<style>
	.text {
		max-width: 720px;
	}
	.why {
		margin-top: 4px;
		color: var(--color-text-secondary);
		text-wrap: balance;
	}
	.why :global(summary) {
		margin: 0 auto;
	}
	.close {
		position: absolute;
		top: 8px;
		right: 8px;
	}
</style>

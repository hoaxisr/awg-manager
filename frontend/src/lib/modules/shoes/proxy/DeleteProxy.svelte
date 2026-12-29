<!-- Вопрос об удалении; занятый удалить нельзя — называем, где он занят, и ведём туда. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Model } from '../api';
	import type { Proxy } from './api';
	import { placesOf } from './rows';

	interface Props {
		/** `null` — не спрашиваем. */
		proxy: Proxy | null;
		model: Model | null;
		onremove: (proxy: Proxy) => void;
		onclose: () => void;
	}

	let { proxy, model, onremove, onclose }: Props = $props();

	const used = $derived(!!proxy && (proxy.usedIn.rules.length > 0 || proxy.usedIn.groups.length > 0 || proxy.usedIn.fallback));
</script>

<ConfirmModal
	open={proxy !== null}
	title={used ? m.m_shoes_proxy_used_title() : m.m_firc_proxy_delete_title({ name: proxy?.title ?? '' })}
	message={proxy && used ? m.m_shoes_proxy_error_in_use({ places: placesOf(proxy, model) }) : m.m_shoes_proxy_delete_text()}
	confirmLabel={used ? m.m_shoes_proxy_open_routing() : m.common_delete()}
	variant={used ? 'primary' : 'danger'}
	onConfirm={() => {
		// `onclose` обнуляет `proxy`, а с ним и `used` — читаем до него.
		const [asked, busy] = [proxy!, used];
		onclose();
		if (busy) void goto('/engine/shoes');
		else onremove(asked);
	}}
	onClose={onclose}
/>

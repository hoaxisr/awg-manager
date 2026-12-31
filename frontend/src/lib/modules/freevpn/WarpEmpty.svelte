<!-- «Нет WARP»: что это такое и одна кнопка. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import { skipCities, skipLabel } from './places';
	import StateBox from './StateBox.svelte';

	interface Props {
		/** Коды пропускаемых серверов. */
		skip: string[];
		locale: string;
		/** Почему получить сейчас нельзя; пусто — можно. */
		blocked: string;
		busy: boolean;
		onget: () => void;
	}

	let { skip, locale, blocked, busy, onget }: Props = $props();

	const desc = $derived.by(() => {
		if (skip.length === 0) return m.m_freevpn_warp_desc();
		const cities = skipCities(skip, locale);
		return cities ? m.m_freevpn_warp_desc_skip_cities({ cities }) : m.m_freevpn_warp_desc_skip({ skip: skipLabel(skip, locale) });
	});
</script>

<p class="kv-desc">{desc}</p>
<StateBox>
	<Button variant="primary" size="md" loading={busy} disabled={blocked !== ''} onclick={onget}>{m.m_freevpn_get()}</Button>
	<span class="sub">{blocked || m.m_freevpn_get_hint()}</span>
</StateBox>

<style>
	.sub {
		font-size: 13px;
	}
</style>

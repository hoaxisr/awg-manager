<!-- «Нет WARP»: что это такое и одна кнопка. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import WarpBox from './WarpBox.svelte';

	interface Props {
		/** Пропускаемые серверы (`skipLabel`); пусто — не пропускаем ни одного. */
		skip: string;
		/** Почему получить сейчас нельзя; пусто — можно. */
		blocked: string;
		busy: boolean;
		onget: () => void;
	}

	let { skip, blocked, busy, onget }: Props = $props();
</script>

<p class="kv-desc">{skip ? m.m_freevpn_warp_desc_skip({ skip }) : m.m_freevpn_warp_desc()}</p>
<WarpBox>
	<Button variant="primary" size="md" loading={busy} disabled={blocked !== ''} onclick={onget}>{m.m_freevpn_get()}</Button>
	<span class="sub">{blocked || m.m_freevpn_get_hint()}</span>
</WarpBox>

<style>
	.sub {
		font-size: 13px;
	}
</style>

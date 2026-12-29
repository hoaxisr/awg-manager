<!-- Низ окна способов: сколько выбрано лишних, «Добавить выбранные» и закрытие. -->
<script lang="ts">
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		count: number;
		/** Сколько из выбранных `fircd` уже не примет. */
		over: number;
		disabled: boolean;
		/** Подпись второй кнопки: «Отмена» или «Закрыть». */
		closeLabel: string;
		onadd: () => void;
		onclose: () => void;
	}

	let { count, over, disabled, closeLabel, onadd, onclose }: Props = $props();
</script>

{#if over}<p class="kv-muted" role="status">{m.m_firc_over_room({ count: over })}</p>{/if}
<div class="kv-actions">
	<Button size="md" variant="primary" disabled={disabled || over > 0} onclick={onadd}>{m.m_firc_add_chosen({ count })}</Button>
	<Button size="md" onclick={onclose}>{closeLabel}</Button>
</div>

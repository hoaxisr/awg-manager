<!-- Подписка или ссылки: переключатель (пока вид не выбран навсегда) и поле ввода. -->
<script lang="ts" module>
	export type SourceKind = 'subscription' | 'links';
</script>

<script lang="ts">
	import { Input, SegmentedControl } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		kind: SourceKind;
		/** Секрет: живёт только в поле ввода. */
		value: string;
		/** Вид уже задан: переключателя нет, ссылка — одна строка. */
		fixed?: boolean;
		onkind?: (kind: SourceKind) => void;
		onvalue: (value: string) => void;
	}

	let { kind, value, fixed = false, onkind, onvalue }: Props = $props();
</script>

{#if !fixed}
	<SegmentedControl
		ariaLabel={m.m_proxy_source()}
		value={kind}
		options={[
			{ value: 'subscription', label: m.m_proxy_kind_subscription() },
			{ value: 'links', label: m.m_proxy_kind_links() },
		]}
		onchange={(next) => onkind?.(next)}
		fullWidth
	/>
{/if}
{#if kind === 'subscription'}
	<Input label={m.m_proxy_url()} {value} oninput={onvalue} autocomplete="off" spellcheck={false} fullWidth />
{:else}
	<Input label={fixed ? m.m_proxy_link_one() : m.m_proxy_links()} {value} oninput={onvalue} rows={fixed ? 3 : 5} autocomplete="off" spellcheck={false} fullWidth />
{/if}

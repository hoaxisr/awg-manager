<!-- Выключение маршрутизации: DNS shoes прописан в роутере (B52) или включён режим политики — сначала спросить. -->
<script lang="ts">
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { getRouterDns } from './api';

	interface Props {
		/** Адрес DNS shoes из состояния. */
		dns: string;
		/** Режим политики в сохранённой модели. */
		policy: boolean;
		ondisable: () => void;
	}

	let { dns, policy, ondisable }: Props = $props();
	/** Открытое окно: прописан ли DNS. */
	let asked = $state<{ listed: boolean } | null>(null);

	/** Читается в момент нажатия. Не прочиталось — спросить. */
	export async function ask(): Promise<void> {
		const listed = await getRouterDns().then((r) => r.listed, () => true);
		if (listed || policy) asked = { listed };
		else ondisable();
	}
</script>

<ConfirmModal
	open={asked !== null}
	title={m.m_shoes_off_title()}
	message={asked?.listed ? m.m_shoes_off_text({ dns }) : m.m_shoes_off_policy()}
	secondary={asked?.listed && policy ? m.m_shoes_off_policy() : undefined}
	confirmLabel={m.m_shoes_off_confirm()}
	onConfirm={() => {
		asked = null;
		ondisable();
	}}
	onClose={() => (asked = null)}
/>

// View-модели вкладок туннельной страницы, разделяемые секциями
// (выделено при декомпозиции routes/+page.svelte).
import type { Subscription, SubscriptionMember } from '$lib/types';

export interface SubscriptionActiveCardVM {
	subscription: Subscription;
	activeMember: SubscriptionMember;
}

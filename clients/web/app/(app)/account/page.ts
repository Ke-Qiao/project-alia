import { redirect } from 'next/navigation';

/** The account page moved under 设置. */
export default function AccountPage() {
  redirect('/settings/account');
}

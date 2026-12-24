import { SettingsNav } from '@/components/views/settings-nav';

export default function SettingsLayout({ children }: React.PropsWithChildren) {
  return (
    <div className="mx-auto flex w-full max-w-240 gap-4 lg:gap-10">
      <SettingsNav />
      <div className="flex min-w-0 flex-1 flex-col gap-6">{children}</div>
    </div>
  );
}

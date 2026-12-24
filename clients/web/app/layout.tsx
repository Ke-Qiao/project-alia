import type { Metadata } from 'next';
import localFont from 'next/font/local';

import { ToastProvider } from '@/components/ui/toast';
import { DataFetchingProvider } from '@/lib/data-provider';
import { themeBootScript } from '@/lib/theme-bootstrap';
import { cn } from '@/lib/utils';

import './globals.css';

// Latin letters and digits; Chinese falls through to MiSans / PingFang SC (see --font-sans).
const hanken = localFont({ src: './fonts/hanken-grotesk.woff2', weight: '100 900', variable: '--font-hanken', display: 'swap' });
// IDs, digests and JSON only.
const jetbrains = localFont({ src: './fonts/jetbrains-mono.woff2', weight: '100 800', variable: '--font-jetbrains', display: 'swap' });

export const metadata: Metadata = {
  title: 'Alia'
};

export default function RootLayout({ children }: React.PropsWithChildren) {
  return (
    <html className={cn(hanken.variable, jetbrains.variable)} lang="zh-CN" suppressHydrationWarning>
      <head>
        {/* eslint-disable-next-line @eslint-react/dom-no-dangerously-set-innerhtml -- static theme boot, no user input */}
        <script dangerouslySetInnerHTML={{ __html: themeBootScript }} />
      </head>
      <body className="relative font-sans antialiased">
        <div className="isolate relative flex min-h-svh flex-col" data-slot="app-page">
          <DataFetchingProvider>
            <ToastProvider>{children}</ToastProvider>
          </DataFetchingProvider>
        </div>
      </body>
    </html>
  );
}

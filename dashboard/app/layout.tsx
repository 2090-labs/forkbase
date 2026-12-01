import type { Metadata, Viewport } from "next";
import { Suspense } from "react";
import "./globals.css";
import { Providers } from "@/components/ui";
import { Gate } from "@/components/shell";

export const metadata: Metadata = {
  title: "Chronobase",
  description: "The Chronobase dashboard",
  robots: { index: false, follow: false },
};

export const viewport: Viewport = { width: "device-width", initialScale: 1 };

// the theme is set before the first paint, so a light-theme user never sees a dark flash
const theme = `try{var t=localStorage.getItem('cb.theme');if(t==='light'){document.documentElement.classList.replace('dark','light')}}catch(e){}`;

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en" className="dark" suppressHydrationWarning>
      <head>
        <script dangerouslySetInnerHTML={{ __html: theme }} />
      </head>
      <body>
        <Providers>
          <Suspense>
            <Gate>{children}</Gate>
          </Suspense>
        </Providers>
      </body>
    </html>
  );
}

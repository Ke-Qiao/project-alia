import type { NextConfig } from 'next';

const nextConfig: NextConfig = {
  // Keep the developer overlay off the phone's bottom navigation.
  devIndicators: false,
  turbopack: {
    root: import.meta.dirname
  }
};

export default nextConfig;

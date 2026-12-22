package com.rustmanager.sigkill;

import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.content.pm.SigningInfo;
import android.os.Build;
import android.util.Base64;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.util.Arrays;

/**
 * Runtime PackageManager binder proxy + optional Orig-APK path redirect
 * injected into patched APKs for signature verification bypass.
 */
public final class SigKillHook {

    public static final String ORIG_APK_ASSET = "rm_orig.apk";
    private static final int GET_SIGNATURES = 0x00000040;
    private static final int GET_SIGNING_CERTIFICATES = 0x08000000;
    private static volatile boolean installed;

    private SigKillHook() {}

    public static void install(Context context, String origCertBase64, boolean enableOrigApkRedirect) {
        if (installed || context == null || origCertBase64 == null || origCertBase64.isEmpty()) {
            return;
        }
        try {
            bypassHiddenApiRestrictions();

            byte[] certBytes = Base64.decode(origCertBase64, Base64.DEFAULT);
            if (certBytes == null || certBytes.length == 0) return;
            final Signature origSig = new Signature(certBytes);
            final String targetPkg = context.getPackageName();
            final String origApkPath = enableOrigApkRedirect ? prepareOrigApkCopy(context) : null;

            Class<?> activityThreadClass = Class.forName("android.app.ActivityThread");
            Method currentActivityThreadMethod = activityThreadClass.getDeclaredMethod("currentActivityThread");
            currentActivityThreadMethod.setAccessible(true);
            Object activityThread = currentActivityThreadMethod.invoke(null);

            Field sPackageManagerField = activityThreadClass.getDeclaredField("sPackageManager");
            sPackageManagerField.setAccessible(true);
            final Object origPm = sPackageManagerField.get(activityThread);
            if (origPm == null) return;

            Class<?> iPackageManagerInterface = Class.forName("android.content.pm.IPackageManager");
            InvocationHandler handler = new PmProxyHandler(origPm, origSig, targetPkg, origApkPath);

            Object proxy = Proxy.newProxyInstance(
                    iPackageManagerInterface.getClassLoader(),
                    new Class<?>[]{iPackageManagerInterface},
                    handler);
            sPackageManagerField.set(activityThread, proxy);

            try {
                PackageManager pm = context.getPackageManager();
                Field mPmField = pm.getClass().getDeclaredField("mPM");
                mPmField.setAccessible(true);
                mPmField.set(pm, proxy);
            } catch (Throwable ignored) {
            }

            if (origApkPath != null) {
                patchContextAppInfo(context, origApkPath);
            }
            installed = true;
        } catch (Throwable ignored) {
        }
    }

    private static final class PmProxyHandler implements InvocationHandler {
        private final Object origPm;
        private final Signature origSig;
        private final String targetPkg;
        private final String origApkPath;

        PmProxyHandler(Object origPm, Signature origSig, String targetPkg, String origApkPath) {
            this.origPm = origPm;
            this.origSig = origSig;
            this.targetPkg = targetPkg;
            this.origApkPath = origApkPath;
        }

        @Override
        public Object invoke(Object proxy, Method method, Object[] args) throws Throwable {
            Object result;
            try {
                result = method.invoke(origPm, args);
            } catch (InvocationTargetException e) {
                Throwable cause = e.getCause();
                throw cause != null ? cause : e;
            }
            try {
                String name = method.getName();
                if (("getPackageInfo".equals(name) || "getPackageInfoVersioned".equals(name))
                        && result instanceof PackageInfo
                        && args != null && args.length >= 2) {
                    PackageInfo pi = (PackageInfo) result;
                    String pkg = resolvePackageNameArg(args[0]);
                    long flags = resolveFlagsArg(args[1]);
                    if (targetPkg.equals(pkg)) {
                        if ((flags & GET_SIGNATURES) != 0 || (flags & GET_SIGNING_CERTIFICATES) != 0) {
                            patchPackageInfo(pi, origSig);
                        }
                        if (origApkPath != null && pi.applicationInfo != null) {
                            pi.applicationInfo.sourceDir = origApkPath;
                            pi.applicationInfo.publicSourceDir = origApkPath;
                        }
                    }
                } else if (("getApplicationInfo".equals(name) || "getApplicationInfoVersioned".equals(name))
                        && result instanceof ApplicationInfo
                        && origApkPath != null
                        && args != null && args.length >= 1) {
                    ApplicationInfo ai = (ApplicationInfo) result;
                    String pkg = resolvePackageNameArg(args[0]);
                    if (targetPkg.equals(pkg)) {
                        ai.sourceDir = origApkPath;
                        ai.publicSourceDir = origApkPath;
                    }
                } else if ("hasSigningCertificate".equals(name) && args != null && args.length >= 3) {
                    String pkg = resolvePackageNameArg(args[0]);
                    if (targetPkg.equals(pkg) && args[1] instanceof byte[]) {
                        byte[] expected = (byte[]) args[1];
                        if (Arrays.equals(expected, origSig.toByteArray())) {
                            return Boolean.TRUE;
                        }
                    }
                } else if ("checkSignatures".equals(name) && args != null && args.length >= 2) {
                    String p1 = resolvePackageNameArg(args[0]);
                    String p2 = resolvePackageNameArg(args[1]);
                    if (targetPkg.equals(p1) && targetPkg.equals(p2)) {
                        return PackageManager.SIGNATURE_MATCH;
                    }
                }
            } catch (Throwable ignored) {
            }
            return result;
        }
    }

    private static void bypassHiddenApiRestrictions() {
        if (Build.VERSION.SDK_INT < 28) return;
        try {
            Class<?> vmRuntimeClass = Class.forName("dalvik.system.VMRuntime");
            Method getRuntime = vmRuntimeClass.getDeclaredMethod("getRuntime");
            getRuntime.setAccessible(true);
            Object vmRuntime = getRuntime.invoke(null);
            Method setExemptions = vmRuntimeClass.getDeclaredMethod("setHiddenApiExemptions", String[].class);
            setExemptions.setAccessible(true);
            setExemptions.invoke(vmRuntime, (Object) new String[]{"L"});
        } catch (Throwable ignored) {
        }
    }

    private static String prepareOrigApkCopy(Context context) {
        try {
            File outDir = new File(context.getCodeCacheDir(), "rm_sig");
            if (!outDir.isDirectory() && !outDir.mkdirs()) return null;
            File outApk = new File(outDir, ORIG_APK_ASSET);
            long verCode = 0;
            try {
                PackageInfo pi = context.getPackageManager().getPackageInfo(context.getPackageName(), 0);
                verCode = pi.lastUpdateTime;
            } catch (Throwable ignored) {
            }
            File marker = new File(outDir, ".ver_" + verCode);
            if (outApk.isFile() && outApk.length() > 0 && marker.exists()) {
                return outApk.getAbsolutePath();
            }
            try (InputStream is = context.getAssets().open(ORIG_APK_ASSET);
                 FileOutputStream fos = new FileOutputStream(outApk)) {
                byte[] buf = new byte[32768];
                int n;
                while ((n = is.read(buf)) != -1) {
                    fos.write(buf, 0, n);
                }
            }
            File[] old = outDir.listFiles();
            if (old != null) {
                for (File f : old) {
                    if (f.getName().startsWith(".ver_")) f.delete();
                }
            }
            marker.createNewFile();
            return outApk.getAbsolutePath();
        } catch (Throwable ignored) {
            return null;
        }
    }

    private static void patchContextAppInfo(Context context, String origApkPath) {
        try {
            ApplicationInfo ai = context.getApplicationInfo();
            if (ai != null) {
                ai.sourceDir = origApkPath;
                ai.publicSourceDir = origApkPath;
            }
        } catch (Throwable ignored) {
        }
    }

    private static String resolvePackageNameArg(Object arg) {
        if (arg instanceof String) return (String) arg;
        if (arg == null) return null;
        for (String fieldName : new String[]{"mPackageName", "packageName"}) {
            try {
                Field f = arg.getClass().getDeclaredField(fieldName);
                f.setAccessible(true);
                Object v = f.get(arg);
                if (v instanceof String) return (String) v;
            } catch (Throwable ignored) {
            }
        }
        try {
            Method m = arg.getClass().getMethod("getPackageName");
            Object v = m.invoke(arg);
            if (v instanceof String) return (String) v;
        } catch (Throwable ignored) {
        }
        return null;
    }

    private static long resolveFlagsArg(Object arg) {
        if (arg instanceof Number) return ((Number) arg).longValue();
        if (arg == null) return 0L;
        for (String mName : new String[]{"getValue", "getLongValue"}) {
            try {
                Method m = arg.getClass().getMethod(mName);
                Object v = m.invoke(arg);
                if (v instanceof Number) return ((Number) v).longValue();
            } catch (Throwable ignored) {
            }
        }
        return 0L;
    }

    @SuppressWarnings("deprecation")
    private static void patchPackageInfo(PackageInfo pi, Signature origSig) {
        if (pi.signatures != null) {
            pi.signatures = new Signature[]{origSig};
        }
        if (Build.VERSION.SDK_INT >= 28 && pi.signingInfo != null) {
            try {
                SigningInfo si = pi.signingInfo;
                Field detailsField = SigningInfo.class.getDeclaredField("mSigningDetails");
                detailsField.setAccessible(true);
                Object details = detailsField.get(si);
                if (details != null) {
                    setSignatureArrayField(details, "mSignatures", origSig);
                    setSignatureArrayField(details, "signatures", origSig);
                    setSignatureArrayField(details, "mPastSigningCertificates", origSig);
                    setSignatureArrayField(details, "pastSigningCertificates", origSig);
                }
            } catch (Throwable ignored) {
            }
        }
    }

    private static void setSignatureArrayField(Object target, String fieldName, Signature origSig) {
        try {
            Field f = target.getClass().getDeclaredField(fieldName);
            f.setAccessible(true);
            Object current = f.get(target);
            if (current != null || fieldName.endsWith("Signatures") || fieldName.equals("signatures")) {
                f.set(target, new Signature[]{origSig});
            }
        } catch (Throwable ignored) {
        }
    }
}

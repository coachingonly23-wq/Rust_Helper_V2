package com.rustmanager.sigkill;

import android.content.ComponentName;
import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.content.pm.PackageManager;
import android.content.pm.ProviderInfo;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;

/**
 * Early-init ContentProvider injected into patched APKs to install
 * {@link SigKillHook} before {@code Application.onCreate()}.
 */
public final class SigKillProvider extends ContentProvider {

    public static final String META_ORIG_SIG = "rm.orig_sig";
    public static final String META_ORIG_APK_REDIRECT = "rm.orig_apk_redirect";

    @Override
    public boolean onCreate() {
        Context ctx = getContext();
        if (ctx != null) {
            String sigB64 = null;
            boolean redirectOrigApk = false;
            try {
                PackageManager pm = ctx.getPackageManager();
                ProviderInfo pi = pm.getProviderInfo(new ComponentName(ctx, SigKillProvider.class),
                        PackageManager.GET_META_DATA);
                if (pi != null && pi.metaData != null) {
                    sigB64 = pi.metaData.getString(META_ORIG_SIG);
                    redirectOrigApk = pi.metaData.getBoolean(META_ORIG_APK_REDIRECT, false);
                }
            } catch (Throwable ignored) {
            }
            if (sigB64 == null) {
                try {
                    Bundle appMeta = ctx.getPackageManager().getApplicationInfo(
                            ctx.getPackageName(), PackageManager.GET_META_DATA).metaData;
                    if (appMeta != null) {
                        sigB64 = appMeta.getString(META_ORIG_SIG);
                        redirectOrigApk = appMeta.getBoolean(META_ORIG_APK_REDIRECT, false);
                    }
                } catch (Throwable ignored) {
                }
            }
            if (sigB64 != null && !sigB64.isEmpty()) {
                SigKillHook.install(ctx, sigB64, redirectOrigApk);
            }
        }
        return true;
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] selectionArgs, String sortOrder) { return null; }
    @Override public String getType(Uri uri) { return null; }
    @Override public Uri insert(Uri uri, ContentValues values) { return null; }
    @Override public int delete(Uri uri, String selection, String[] selectionArgs) { return 0; }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] selectionArgs) { return 0; }
}

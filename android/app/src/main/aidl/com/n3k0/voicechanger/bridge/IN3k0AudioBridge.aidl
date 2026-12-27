// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.bridge;

import android.os.IBinder;
import android.os.ParcelFileDescriptor;

interface IN3k0AudioBridge {
    int ping() = 1;
    void registerClient(IBinder clientToken) = 2;
    ParcelFileDescriptor getShmFd() = 3;
    boolean setAssetFd(String relPath, in ParcelFileDescriptor fd) = 4;
    boolean startSession(
        boolean lowLatency,
        boolean echoCancel,
        double f0Init,
        double timbreInit,
        double h12Init,
        double confInit,
        in String[] paramKeys,
        in double[] paramVals,
        boolean allAppsMode,
        in int[] targetUids,
        boolean callModeEnabled
    ) = 5;
    void stopSession() = 6;
    void setParamId(int id, double val) = 7;
    void setParamsBatch(in int[] ids, in double[] vals) = 8;
    void relearn() = 9;
    void recordStart(in ParcelFileDescriptor wetFd, in ParcelFileDescriptor dryFd) = 10;
    void recordStop() = 11;
    boolean rvcLoadFds(
        in ParcelFileDescriptor voiceFd,
        in ParcelFileDescriptor voice2Fd,
        in ParcelFileDescriptor vecFd,
        in ParcelFileDescriptor fcpeFd,
        in ParcelFileDescriptor indexFd
    ) = 12;
    void rvcUnload() = 13;
    void updateTargetUids(boolean allAppsMode, in int[] targetUids) = 14;
    String runSelfTest() = 15;
    String probeCallHal() = 16;
    boolean setCallModeEnabled(boolean enabled) = 17;
    void shutdown() = 18;

    // Shizuku UserService destroy transaction (FIRST_CALL_TRANSACTION + 16777114 = 16777115)
    void destroy() = 16777114;
}

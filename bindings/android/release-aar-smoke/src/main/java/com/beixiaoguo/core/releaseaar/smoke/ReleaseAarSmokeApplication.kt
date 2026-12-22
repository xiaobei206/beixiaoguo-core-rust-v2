package com.beixiaoguo.core.releaseaar.smoke

import android.app.Application
import android.util.Log

class ReleaseAarSmokeApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        Log.i("BeixiaoguoR8Smoke", "Native ABI v2 release AAR smoke application started")
    }
}

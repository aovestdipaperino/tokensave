#if DEBUG_ONLY && !RELEASE_ONLY
class View { string Text = "debug"; }
#elif RELEASE_ONLY
class View { string Text = "release"; }
#else
class View { string Text = "fallback"; }
#endif

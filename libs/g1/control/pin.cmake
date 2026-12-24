file(SHA256 "${DLL}" digest)
file(MAKE_DIRECTORY "${OUT}")
file(CONFIGURE OUTPUT "${OUT}/firmware_pin.cpp"
    CONTENT "namespace ddea::g1 { extern const char firmware_sha256[] = \"@digest@\"; }\n" @ONLY)

# Mutate only a private copy; platform and control tests may run concurrently.
file(MAKE_DIRECTORY "${SCRATCH}")
file(COPY_FILE "${TEST_EXE}" "${SCRATCH}/probe.exe")
file(COPY_FILE "${DLL}" "${SCRATCH}/ddea_g1_firmware.dll")
file(APPEND "${SCRATCH}/ddea_g1_firmware.dll" "tampered")
execute_process(COMMAND "${SCRATCH}/probe.exe" --tamper COMMAND_ERROR_IS_FATAL ANY)

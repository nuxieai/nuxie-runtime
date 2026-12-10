#ifndef NUX_PRODUCT_EXTENSION_H
#define NUX_PRODUCT_EXTENSION_H

#include "nux_capi_apple.h"

#ifdef __cplusplus
extern "C" {
#endif

/**
 * Import caller-authenticated Nuxie scene bytes after enabling the authored-
 * data converter format used by published product experiences.
 *
 * Pointer, result, and ownership semantics are identical to
 * nux_file_import_metal. The returned file and its occurrences remain bound
 * to the supplied renderer generation and must be reimported after reattach.
 */
NuxStatus nux_product_file_import_configured(NuxRenderer *renderer,
                                             const uint8_t *bytes,
                                             size_t len,
                                             const NuxFileImportConfig *config,
                                             NuxFile **out_file,
                                             NuxCapiResult **out_result);

/**
 * Register or update caller-authenticated enveloped RSTB shader bytes by name
 * directly on `file` with trusted native Metal MSL provenance used by
 * published product experiences.
 *
 * Pointer, lifetime, and status semantics are identical to
 * nux_file_register_shader. Works identically whether called before or after
 * nux_file_register_script.
 */
NuxStatus nux_product_file_register_shader(NuxFile *file,
                                           NuxStringView name,
                                           const uint8_t *bytes,
                                           size_t len);

#ifdef __cplusplus
}
#endif

#endif /* NUX_PRODUCT_EXTENSION_H */

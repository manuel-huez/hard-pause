#ifndef HARD_PAUSE_SYNC_H
#define HARD_PAUSE_SYNC_H

#include "../../rust/include/hard_pause_core.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Device sync and signed internet time. All messages are JSON. A call returns 0 with a
 * response, -1 for invalid input or -2 on internal failure. Release a response with
 * hp_core_free. A node may be used from several threads.
 */
typedef struct HpSyncNode HpSyncNode;

/* Input: {"name","platform","saved"?}. Returns NULL when the input is invalid. An
 * unreadable `saved` starts a new device without paired devices. The node runs until
 * the process ends.
 */
HpSyncNode *hp_sync_start(const uint8_t *input, size_t input_len);

/* Input: {"state","wallTime","continuousTime","bootIdentifier"?}.
 * Response: {"state"?,"save"?}. Commit `state`; write `save` and call hp_sync_saved.
 */
int32_t hp_sync_exchange(const HpSyncNode *node, const uint8_t *input, size_t input_len,
                         HpCoreBuffer *out);
void hp_sync_saved(const HpSyncNode *node);

/* Input: {"op","request"?} of a sync request. Response: {"sync"} or {"error"}. */
int32_t hp_sync_handle(const HpSyncNode *node, const uint8_t *input, size_t input_len,
                       HpCoreBuffer *out);

#ifdef __cplusplus
}
#endif

#endif

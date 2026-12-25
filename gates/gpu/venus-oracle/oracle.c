/*
 * The Venus oracle: runs virglrenderer's own command-stream decoders and
 * reply encoders over a stream, with the host's live-object table and a
 * canned device.
 *
 *   oracle decode FILE
 *   oracle replies FILE OUT
 */
#include <inttypes.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "vkr_context.h"
#include "venus-protocol/vn_protocol_renderer.h"
#include "venus-protocol/vn_protocol_renderer_dispatches.h"

void
_debug_assert_fail(const char *expr, const char *file, unsigned line, const char *function)
{
   fprintf(stderr, "oracle: assertion failed: %s at %s:%u in %s\n", expr, file, line, function);
   abort();
}

uint64_t
debug_get_flags_option(const char *name, const struct debug_named_value *flags, uint64_t dfault)
{
   (void)name;
   (void)flags;
   return dfault;
}

void
virgl_prefixed_logv(const char *domain,
                    enum virgl_log_level_flags log_level,
                    const char *fmt,
                    va_list va)
{
   (void)log_level;
   fprintf(stderr, "oracle: %s: ", domain);
   vfprintf(stderr, fmt, va);
   fputc('\n', stderr);
}

static uint8_t *reply_buf;
static size_t reply_cap = 1024 * 1024;
static struct vkr_resource reply_res;

static uint32_t
oracle_hash_u64(const void *key)
{
   return _mesa_hash_data(key, sizeof(uint64_t));
}

static bool
oracle_key_u64_equal(const void *a, const void *b)
{
   return memcmp(a, b, sizeof(uint64_t)) == 0;
}

static struct vkr_object *
oracle_find(struct vkr_context *ctx, uint64_t id)
{
   struct hash_entry *entry;
   if (!id)
      return NULL;
   mtx_lock(&ctx->object_mutex);
   entry = _mesa_hash_table_search(ctx->object_table, &id);
   mtx_unlock(&ctx->object_mutex);
   return entry ? entry->data : NULL;
}

static void
oracle_add(struct vkr_context *ctx, VkObjectType type, uint64_t id)
{
   struct vkr_object *obj;
   if (!id || oracle_find(ctx, id)) {
      fprintf(stderr, "oracle: invalid or duplicate object id %" PRIu64 " (type %d)\n", id,
              (int)type);
      ctx->cs_fatal_error = true;
      return;
   }
   obj = vkr_object_alloc(sizeof(*obj), type, id);
   if (!obj) {
      ctx->cs_fatal_error = true;
      return;
   }
   obj->handle.u64 = (uint64_t)(uintptr_t)obj;
   mtx_lock(&ctx->object_mutex);
   _mesa_hash_table_insert(ctx->object_table, &obj->id, obj);
   mtx_unlock(&ctx->object_mutex);
}

static void
oracle_remove_obj(struct vkr_context *ctx, struct vkr_object *obj)
{
   struct hash_entry *entry;
   if (!obj || !obj->id) {
      ctx->cs_fatal_error = true;
      return;
   }
   mtx_lock(&ctx->object_mutex);
   entry = _mesa_hash_table_search(ctx->object_table, &obj->id);
   if (!entry) {
      mtx_unlock(&ctx->object_mutex);
      ctx->cs_fatal_error = true;
      return;
   }
   _mesa_hash_table_remove(ctx->object_table, entry);
   mtx_unlock(&ctx->object_mutex);
   free(obj);
}

static uint64_t
oracle_id(const void *handle, VkObjectType type)
{
   return vn_cs_handle_load_id((const void **)handle, type);
}

static void
oracle_create(struct vn_dispatch_context *dispatch,
              VkObjectType type,
              const void *handle,
              VkResult *ret)
{
   struct vkr_context *ctx = dispatch->data;
   uint64_t id = oracle_id(handle, type);
   oracle_add(ctx, type, id);
   if (ret)
      *ret = VK_SUCCESS;
}

#define O_DISPATCH(name, ...)                                                          \
   static void o_dispatch_##name(struct vn_dispatch_context *dispatch,                 \
                                 struct vn_command_##name *args)

O_DISPATCH(vkCreateInstance)
{
   oracle_create(dispatch, VK_OBJECT_TYPE_INSTANCE, args->pInstance, &args->ret);
}

O_DISPATCH(vkDestroyInstance)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->instance);
}

O_DISPATCH(vkEnumeratePhysicalDevices)
{
   struct vkr_context *ctx = dispatch->data;
   uint32_t count = args->pPhysicalDeviceCount ? *args->pPhysicalDeviceCount : 0;
   for (uint32_t i = 0; i < count; i++) {
      uint64_t id = oracle_id(&args->pPhysicalDevices[i], VK_OBJECT_TYPE_PHYSICAL_DEVICE);
      oracle_add(ctx, VK_OBJECT_TYPE_PHYSICAL_DEVICE, id);
   }
   args->ret = VK_SUCCESS;
}

O_DISPATCH(vkGetPhysicalDeviceMemoryProperties)
{
   VkPhysicalDeviceMemoryProperties *mp = args->pMemoryProperties;
   memset(mp, 0, sizeof(*mp));
   mp->memoryTypeCount = 2;
   mp->memoryTypes[0].propertyFlags =
      VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
   mp->memoryTypes[0].heapIndex = 0;
   mp->memoryTypes[1].propertyFlags = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
   mp->memoryTypes[1].heapIndex = 0;
   mp->memoryHeapCount = 1;
   mp->memoryHeaps[0].size = 1ULL << 33;
   mp->memoryHeaps[0].flags = VK_MEMORY_HEAP_DEVICE_LOCAL_BIT;
}

O_DISPATCH(vkCreateDevice)
{
   oracle_create(dispatch, VK_OBJECT_TYPE_DEVICE, args->pDevice, &args->ret);
}

O_DISPATCH(vkDestroyDevice)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->device);
}

O_DISPATCH(vkQueueSubmit)
{
   args->ret = VK_SUCCESS;
}

O_DISPATCH(vkAllocateMemory)
{
   printf("MEMORY size %" PRIu64 " type %u\n", args->pAllocateInfo->allocationSize,
          args->pAllocateInfo->memoryTypeIndex);
   oracle_create(dispatch, VK_OBJECT_TYPE_DEVICE_MEMORY, args->pMemory, &args->ret);
}

O_DISPATCH(vkFreeMemory)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->memory);
}

O_DISPATCH(vkBindBufferMemory)
{
   args->ret = VK_SUCCESS;
}

O_DISPATCH(vkBindImageMemory)
{
   args->ret = VK_SUCCESS;
}

O_DISPATCH(vkGetBufferMemoryRequirements)
{
   *args->pMemoryRequirements =
      (VkMemoryRequirements){ .size = 65536, .alignment = 4096, .memoryTypeBits = 0x7 };
}

O_DISPATCH(vkGetImageMemoryRequirements)
{
   *args->pMemoryRequirements =
      (VkMemoryRequirements){ .size = 262144, .alignment = 65536, .memoryTypeBits = 0x7 };
}

O_DISPATCH(vkCreateFence)
{
   oracle_create(dispatch, VK_OBJECT_TYPE_FENCE, args->pFence, &args->ret);
}

O_DISPATCH(vkDestroyFence)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->fence);
}

O_DISPATCH(vkWaitForFences)
{
   args->ret = VK_SUCCESS;
}

O_DISPATCH(vkCreateBuffer)
{
   oracle_create(dispatch, VK_OBJECT_TYPE_BUFFER, args->pBuffer, &args->ret);
}

O_DISPATCH(vkDestroyBuffer)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->buffer);
}

O_DISPATCH(vkCreateImage)
{
   oracle_create(dispatch, VK_OBJECT_TYPE_IMAGE, args->pImage, &args->ret);
}

O_DISPATCH(vkDestroyImage)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->image);
}

O_DISPATCH(vkCreateImageView)
{
   oracle_create(dispatch, VK_OBJECT_TYPE_IMAGE_VIEW, args->pView, &args->ret);
}

O_DISPATCH(vkDestroyImageView)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->imageView);
}

O_DISPATCH(vkCreateShaderModule)
{
   oracle_create(dispatch, VK_OBJECT_TYPE_SHADER_MODULE, args->pShaderModule, &args->ret);
}

O_DISPATCH(vkDestroyShaderModule)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->shaderModule);
}

O_DISPATCH(vkCreateGraphicsPipelines)
{
   struct vkr_context *ctx = dispatch->data;
   for (uint32_t i = 0; i < args->createInfoCount; i++) {
      uint64_t id = oracle_id(&args->pPipelines[i], VK_OBJECT_TYPE_PIPELINE);
      oracle_add(ctx, VK_OBJECT_TYPE_PIPELINE, id);
   }
   args->ret = VK_SUCCESS;
}

O_DISPATCH(vkDestroyPipeline)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->pipeline);
}

O_DISPATCH(vkCreatePipelineLayout)
{
   oracle_create(dispatch, VK_OBJECT_TYPE_PIPELINE_LAYOUT, args->pPipelineLayout, &args->ret);
}

O_DISPATCH(vkDestroyPipelineLayout)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->pipelineLayout);
}

O_DISPATCH(vkCreateCommandPool)
{
   oracle_create(dispatch, VK_OBJECT_TYPE_COMMAND_POOL, args->pCommandPool, &args->ret);
}

O_DISPATCH(vkDestroyCommandPool)
{
   oracle_remove_obj(dispatch->data, (struct vkr_object *)(uintptr_t)args->commandPool);
}

O_DISPATCH(vkAllocateCommandBuffers)
{
   struct vkr_context *ctx = dispatch->data;
   uint32_t count =
      args->pAllocateInfo ? args->pAllocateInfo->commandBufferCount : 0;
   for (uint32_t i = 0; i < count; i++) {
      uint64_t id = oracle_id(&args->pCommandBuffers[i], VK_OBJECT_TYPE_COMMAND_BUFFER);
      oracle_add(ctx, VK_OBJECT_TYPE_COMMAND_BUFFER, id);
   }
   args->ret = VK_SUCCESS;
}

O_DISPATCH(vkBeginCommandBuffer)
{
   args->ret = VK_SUCCESS;
}

O_DISPATCH(vkEndCommandBuffer)
{
   args->ret = VK_SUCCESS;
}

O_DISPATCH(vkGetDeviceQueue2)
{
   oracle_create(dispatch, VK_OBJECT_TYPE_QUEUE, args->pQueue, NULL);
}

O_DISPATCH(vkSetReplyCommandStreamMESA)
{
   struct vkr_context *ctx = dispatch->data;
   const VkCommandStreamDescriptionMESA *desc = args->pStream;
   memset(&reply_res, 0, sizeof(reply_res));
   reply_res.res_id = desc->resourceId;
   reply_res.fd_type = VIRGL_RESOURCE_FD_SHM;
   reply_res.u.data = reply_buf;
   reply_res.size = reply_cap;
   vkr_cs_encoder_set_stream(&ctx->encoder, &reply_res, desc->offset, desc->size);
}

O_DISPATCH(vkCmdPipelineBarrier)
{
   printf("BARRIER %u %u %u %u %u %u", args->srcStageMask, args->dstStageMask,
          args->dependencyFlags, args->memoryBarrierCount, args->bufferMemoryBarrierCount,
          args->imageMemoryBarrierCount);
   for (uint32_t i = 0; i < args->imageMemoryBarrierCount; i++) {
      const VkImageMemoryBarrier *b = &args->pImageMemoryBarriers[i];
      printf(" IMAGE %u %u %u %u %u %u %u %u %u %u %u %u", (uint32_t)b->sType,
             b->srcAccessMask, b->dstAccessMask, (uint32_t)b->oldLayout,
             (uint32_t)b->newLayout, b->srcQueueFamilyIndex, b->dstQueueFamilyIndex,
             b->subresourceRange.aspectMask, b->subresourceRange.baseMipLevel,
             b->subresourceRange.levelCount, b->subresourceRange.baseArrayLayer,
             b->subresourceRange.layerCount);
   }
   printf("\n");
}

O_DISPATCH(vkCmdCopyBufferToImage)
{
   printf("COPY %u %u", (uint32_t)args->dstImageLayout, args->regionCount);
   for (uint32_t i = 0; i < args->regionCount; i++) {
      const VkBufferImageCopy *r = &args->pRegions[i];
      printf(" REGION %" PRIu64 " %u %u %u %u %u %u %d %d %d %u %u %u",
             r->bufferOffset, r->bufferRowLength, r->bufferImageHeight,
             r->imageSubresource.aspectMask, r->imageSubresource.mipLevel,
             r->imageSubresource.baseArrayLayer, r->imageSubresource.layerCount,
             r->imageOffset.x, r->imageOffset.y, r->imageOffset.z,
             r->imageExtent.width, r->imageExtent.height, r->imageExtent.depth);
   }
   printf("\n");
}

O_DISPATCH(vkCmdBeginRendering) { (void)args; }
O_DISPATCH(vkCmdEndRendering) { (void)args; }
O_DISPATCH(vkCmdBindPipeline) { (void)args; }
O_DISPATCH(vkCmdSetViewport) { (void)args; }
O_DISPATCH(vkCmdSetScissor) { (void)args; }
O_DISPATCH(vkCmdDraw) { (void)args; }
O_DISPATCH(vkCmdCopyImageToBuffer) { (void)args; }

static void
init_dispatch(struct vkr_context *ctx)
{
   struct vn_dispatch_context *d = &ctx->dispatch;
   d->data = ctx;
   d->encoder = (struct vn_cs_encoder *)&ctx->encoder;
   d->decoder = (struct vn_cs_decoder *)&ctx->decoder;
   d->debug_log = NULL;
#define SET(name) d->dispatch_##name = o_dispatch_##name
   SET(vkCreateInstance);
   SET(vkDestroyInstance);
   SET(vkEnumeratePhysicalDevices);
   SET(vkGetPhysicalDeviceMemoryProperties);
   SET(vkCreateDevice);
   SET(vkDestroyDevice);
   SET(vkQueueSubmit);
   SET(vkAllocateMemory);
   SET(vkFreeMemory);
   SET(vkBindBufferMemory);
   SET(vkBindImageMemory);
   SET(vkGetBufferMemoryRequirements);
   SET(vkGetImageMemoryRequirements);
   SET(vkCreateFence);
   SET(vkDestroyFence);
   SET(vkWaitForFences);
   SET(vkCreateBuffer);
   SET(vkDestroyBuffer);
   SET(vkCreateImage);
   SET(vkDestroyImage);
   SET(vkCreateImageView);
   SET(vkDestroyImageView);
   SET(vkCreateShaderModule);
   SET(vkDestroyShaderModule);
   SET(vkCreateGraphicsPipelines);
   SET(vkDestroyPipeline);
   SET(vkCreatePipelineLayout);
   SET(vkDestroyPipelineLayout);
   SET(vkCreateCommandPool);
   SET(vkDestroyCommandPool);
   SET(vkAllocateCommandBuffers);
   SET(vkBeginCommandBuffer);
   SET(vkEndCommandBuffer);
   SET(vkGetDeviceQueue2);
   SET(vkSetReplyCommandStreamMESA);
   SET(vkCmdPipelineBarrier);
   SET(vkCmdCopyBufferToImage);
   SET(vkCmdBeginRendering);
   SET(vkCmdEndRendering);
   SET(vkCmdBindPipeline);
   SET(vkCmdSetViewport);
   SET(vkCmdSetScissor);
   SET(vkCmdDraw);
   SET(vkCmdCopyImageToBuffer);
#undef SET
}

static uint8_t *
read_file(const char *path, size_t *size)
{
   FILE *f = fopen(path, "rb");
   uint8_t *data;
   long n;
   if (!f) {
      perror(path);
      return NULL;
   }
   if (fseek(f, 0, SEEK_END) != 0) {
      fclose(f);
      return NULL;
   }
   n = ftell(f);
   if (n < 0 || fseek(f, 0, SEEK_SET) != 0) {
      fclose(f);
      return NULL;
   }
   data = malloc((size_t)n ? (size_t)n : 1);
   if (!data) {
      fclose(f);
      return NULL;
   }
   if (fread(data, 1, (size_t)n, f) != (size_t)n) {
      fclose(f);
      free(data);
      return NULL;
   }
   fclose(f);
   *size = (size_t)n;
   return data;
}

int
main(int argc, char **argv)
{
   int replies_mode;
   const char *in_path;
   const char *out_path = NULL;
   uint8_t *stream;
   size_t stream_size;
   struct vkr_context ctx;
   int rc = 0;

   if (argc == 3 && strcmp(argv[1], "decode") == 0) {
      replies_mode = 0;
      in_path = argv[2];
   } else if (argc == 4 && strcmp(argv[1], "replies") == 0) {
      replies_mode = 1;
      in_path = argv[2];
      out_path = argv[3];
   } else {
      fprintf(stderr, "usage: %s decode FILE\n       %s replies FILE OUT\n", argv[0], argv[0]);
      return 2;
   }

   stream = read_file(in_path, &stream_size);
   if (!stream)
      return 1;
   reply_buf = calloc(1, reply_cap);
   if (!reply_buf) {
      free(stream);
      return 1;
   }

   memset(&ctx, 0, sizeof(ctx));
   if (mtx_init(&ctx.object_mutex, mtx_plain) != thrd_success) {
      fprintf(stderr, "oracle: object mutex\n");
      return 1;
   }
   ctx.object_table = _mesa_hash_table_create(NULL, oracle_hash_u64, oracle_key_u64_equal);
   if (!ctx.object_table) {
      fprintf(stderr, "oracle: object table\n");
      return 1;
   }
   if (vkr_cs_encoder_init(&ctx.encoder, &ctx.cs_fatal_error) != thrd_success) {
      fprintf(stderr, "oracle: encoder\n");
      return 1;
   }
   if (vkr_cs_decoder_init(&ctx.decoder, &ctx) != thrd_success) {
      fprintf(stderr, "oracle: decoder\n");
      return 1;
   }
   init_dispatch(&ctx);
   vkr_cs_decoder_set_buffer_stream(&ctx.decoder, stream, stream_size);

   while (ctx.decoder.cur < ctx.decoder.end) {
      const uint8_t *start = ctx.decoder.cur;
      uint32_t cmd_type = 0;
      uint32_t cmd_flags = 0;
      size_t len;
      if ((size_t)(ctx.decoder.end - start) >= 8) {
         memcpy(&cmd_type, start, 4);
         memcpy(&cmd_flags, start + 4, 4);
      }
      vn_dispatch_command(&ctx.dispatch);
      len = (size_t)(ctx.decoder.cur - start);
      if (ctx.cs_fatal_error || vkr_cs_decoder_get_fatal(&ctx.decoder)) {
         fprintf(stderr, "oracle: command %u flags %u failed after %zu bytes\n", cmd_type,
                 cmd_flags, len);
         rc = 1;
         break;
      }
      printf("COMMAND %u %u %zu ok\n", cmd_type, cmd_flags, len);
   }
   if (rc == 0 && ctx.decoder.cur != ctx.decoder.end) {
      fprintf(stderr, "oracle: trailing bytes\n");
      rc = 1;
   }

   if (rc == 0 && replies_mode) {
      FILE *out = fopen(out_path, "wb");
      const uint8_t *base = NULL;
      size_t written = 0;
      if (!out) {
         perror(out_path);
         rc = 1;
      } else {
         if (ctx.encoder.stream.resource)
            base = ctx.encoder.stream.resource->u.data + ctx.encoder.stream.offset;
         if (base && ctx.encoder.cur >= base)
            written = (size_t)(ctx.encoder.cur - base);
         if (written && fwrite(base, 1, written, out) != written) {
            perror(out_path);
            rc = 1;
         }
         if (fclose(out) != 0) {
            perror(out_path);
            rc = 1;
         }
      }
   }

   vkr_cs_decoder_fini(&ctx.decoder);
   vkr_cs_encoder_fini(&ctx.encoder);
   _mesa_hash_table_destroy(ctx.object_table, NULL);
   mtx_destroy(&ctx.object_mutex);
   free(reply_buf);
   free(stream);
   return rc;
}

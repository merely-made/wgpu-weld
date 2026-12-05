// SPDX-License-Identifier: MPL-2.0
// The caller owns the source until this call returns. Both paths produce
// independent pixels, even when CEF immediately reuses its allocation.
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <GLES2/gl2ext.h>
#include <gbm.h>
#include <dlfcn.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

struct plane {
    int fd, offset, pitch;
};
struct source {
    int width, height, count;
    uint32_t format;
    uint64_t modifier;
    struct plane planes[4];
};
static const uint64_t implicit_layout = UINT64_C(0x00ffffffffffffff);

#define EGL_CALLS(X) \
    X(eglGetProcAddress) \
    X(eglGetCurrentDisplay) \
    X(eglGetCurrentContext) \
    X(eglGetCurrentSurface) \
    X(eglQueryAPI) \
    X(eglBindAPI) \
    X(eglGetPlatformDisplay) \
    X(eglInitialize) \
    X(eglChooseConfig) \
    X(eglCreateContext) \
    X(eglMakeCurrent) \
    X(eglDestroyContext) \
    X(eglTerminate)
#define GL_CALLS(X) \
    X(glGenTextures) \
    X(glDeleteTextures) \
    X(glBindTexture) \
    X(glGenFramebuffers) \
    X(glDeleteFramebuffers) \
    X(glBindFramebuffer) \
    X(glFramebufferTexture2D) \
    X(glCheckFramebufferStatus) \
    X(glBlitFramebuffer) \
    X(glFinish) \
    X(glGetError)
struct copier {
    struct gbm_device *gbm;
    void *egl;
    EGLDisplay display;
    EGLContext context;
#define DECLARE(name) __typeof__(&name) name;
    EGL_CALLS(DECLARE)
    GL_CALLS(DECLARE)
#undef DECLARE
    PFNEGLCREATEIMAGEKHRPROC create_image;
    PFNEGLDESTROYIMAGEKHRPROC destroy_image;
    PFNGLEGLIMAGETARGETTEXTURE2DOESPROC bind_image;
};

struct copier *weld_copier_new(int drm_fd) {
    struct copier *c = calloc(1, sizeof(*c));
    if (!c) {
        return NULL;
    }
    c->gbm = gbm_create_device(drm_fd);
    if (!c->gbm) {
        free(c);
        return NULL;
    }
    return c;
}

void weld_copier_destroy(struct copier *c) {
    if (c->context) {
        c->eglDestroyContext(c->display, c->context);
    }
    if (c->display) {
        c->eglTerminate(c->display);
    }
    if (c->egl) {
        dlclose(c->egl);
    }
    gbm_device_destroy(c->gbm);
    free(c);
}

static int load_gpu(struct copier *c) {
    if (!c->egl) {
        c->egl = dlopen("libEGL.so.1", RTLD_NOW | RTLD_LOCAL);
    }
    if (!c->egl) {
        return 0;
    }
#define LOAD_EGL(name)                                                                             \
    if (!(c->name = dlsym(c->egl, #name)))                                                         \
        return 0;
    EGL_CALLS(LOAD_EGL)
#undef LOAD_EGL
#define LOAD_GL(name)                                                                              \
    if (!(c->name = (__typeof__(c->name))c->eglGetProcAddress(#name)))                             \
        return 0;
    GL_CALLS(LOAD_GL)
#undef LOAD_GL
    c->create_image = (PFNEGLCREATEIMAGEKHRPROC)c->eglGetProcAddress("eglCreateImageKHR");
    c->destroy_image = (PFNEGLDESTROYIMAGEKHRPROC)c->eglGetProcAddress("eglDestroyImageKHR");
    c->bind_image =
        (PFNGLEGLIMAGETARGETTEXTURE2DOESPROC)c->eglGetProcAddress("glEGLImageTargetTexture2DOES");
    return c->create_image && c->destroy_image && c->bind_image;
}

static int bind_context(struct copier *c) {
    if (!c->eglBindAPI(EGL_OPENGL_ES_API)) {
        return 0;
    }
    if (!c->display) {
        EGLDisplay d = c->eglGetPlatformDisplay(EGL_PLATFORM_GBM_KHR, c->gbm, NULL);
        if (!d || !c->eglInitialize(d, NULL, NULL)) {
            return 0;
        }
        c->display = d;
    }
    if (!c->context) {
        const EGLint attrs[] = {EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT, EGL_SURFACE_TYPE, 0,
                                EGL_NONE};
        const EGLint es3[] = {EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE};
        EGLConfig config;
        EGLint count = 0;
        if (!c->eglChooseConfig(c->display, attrs, &config, 1, &count) || !count) {
            return 0;
        }
        c->context = c->eglCreateContext(c->display, config, EGL_NO_CONTEXT, es3);
    }
    return c->context && c->eglMakeCurrent(c->display, EGL_NO_SURFACE, EGL_NO_SURFACE, c->context);
}

static EGLImageKHR import_image(const struct copier *c, const struct source *s) {
    static const EGLint keys[4][5] = {
        {EGL_DMA_BUF_PLANE0_FD_EXT, EGL_DMA_BUF_PLANE0_OFFSET_EXT, EGL_DMA_BUF_PLANE0_PITCH_EXT,
         EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT},
        {EGL_DMA_BUF_PLANE1_FD_EXT, EGL_DMA_BUF_PLANE1_OFFSET_EXT, EGL_DMA_BUF_PLANE1_PITCH_EXT,
         EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT},
        {EGL_DMA_BUF_PLANE2_FD_EXT, EGL_DMA_BUF_PLANE2_OFFSET_EXT, EGL_DMA_BUF_PLANE2_PITCH_EXT,
         EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT},
        {EGL_DMA_BUF_PLANE3_FD_EXT, EGL_DMA_BUF_PLANE3_OFFSET_EXT, EGL_DMA_BUF_PLANE3_PITCH_EXT,
         EGL_DMA_BUF_PLANE3_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE3_MODIFIER_HI_EXT},
    };
    EGLint attrs[6 + 4 * 10 + 1] = {
        EGL_WIDTH, s->width, EGL_HEIGHT, s->height, EGL_LINUX_DRM_FOURCC_EXT, (EGLint)s->format};
    int n = 6;
    for (int i = 0; i < s->count; ++i) {
        const struct plane *p = &s->planes[i];
        EGLint values[] = {p->fd, p->offset, p->pitch, (EGLint)s->modifier,
                           (EGLint)(s->modifier >> 32)};
        // Omit modifier attributes entirely on an implicit allocation.
        const int fields = s->modifier == implicit_layout ? 3 : 5;
        for (int j = 0; j < fields; ++j) {
            attrs[n++] = keys[i][j];
            attrs[n++] = values[j];
        }
    }
    attrs[n] = EGL_NONE;
    return c->create_image(c->display, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, NULL, attrs);
}

// On success the fd belongs to the caller; failure returns a static reason.
const char *weld_snapshot_gpu(struct copier *c, const struct source *s, int *out_fd,
                              uint32_t *pitch) {
    if (!c->context && !load_gpu(c)) {
        return "EGL image operations unavailable";
    }
    EGLDisplay previous = c->eglGetCurrentDisplay();
    EGLContext old_context = c->eglGetCurrentContext();
    EGLSurface old_read = c->eglGetCurrentSurface(EGL_READ),
               old_draw = c->eglGetCurrentSurface(EGL_DRAW);
    EGLenum old_api = c->eglQueryAPI();
    const char *error = "could not make the EGL copy context current";
    struct gbm_bo *bo = NULL;
    int fd = -1;
    GLuint textures[2] = {0}, fbos[2] = {0};
    EGLImageKHR images[2] = {EGL_NO_IMAGE_KHR, EGL_NO_IMAGE_KHR};
    if (!bind_context(c)) {
        goto restore;
    }
    const uint64_t linear = 0;
    error = "could not allocate a renderable, explicitly linear DMA-BUF";
    bo = gbm_bo_create_with_modifiers2(c->gbm, s->width, s->height, s->format, &linear, 1,
                                       GBM_BO_USE_RENDERING);
    if (!bo || gbm_bo_get_modifier(bo) != linear || gbm_bo_get_plane_count(bo) != 1 ||
        gbm_bo_get_offset(bo, 0) != 0) {
        goto cleanup;
    }
    fd = gbm_bo_get_fd(bo);
    if (fd < 0) {
        goto cleanup;
    }
    struct source dest = {.width = s->width,
                          .height = s->height,
                          .format = s->format,
                          .count = 1,
                          .modifier = linear,
                          .planes = {{fd, 0, (int)gbm_bo_get_stride(bo)}}};
    c->glGenTextures(2, textures);
    c->glGenFramebuffers(2, fbos);
    for (int i = 0; i < 2; ++i) {
        error =
            i ? "could not attach the EGL destination" : "driver could not import the CEF source";
        images[i] = import_image(c, i ? &dest : s);
        if (!images[i]) {
            goto cleanup;
        }
        c->glBindTexture(GL_TEXTURE_2D, textures[i]);
        c->bind_image(GL_TEXTURE_2D, images[i]);
        c->glBindFramebuffer(GL_FRAMEBUFFER, fbos[i]);
        c->glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, textures[i],
                                  0);
        if (c->glGetError() ||
            c->glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
            goto cleanup;
        }
    }
    c->glBindFramebuffer(GL_READ_FRAMEBUFFER, fbos[0]);
    c->glBindFramebuffer(GL_DRAW_FRAMEBUFFER, fbos[1]);
    c->glBlitFramebuffer(0, 0, s->width, s->height, 0, 0, s->width, s->height, GL_COLOR_BUFFER_BIT,
                         GL_NEAREST);
    c->glFinish(); // CEF may overwrite the input on callback return.
    error = "GPU snapshot did not complete";
    if (c->glGetError()) {
        goto cleanup;
    }
    *pitch = gbm_bo_get_stride(bo);
    error = NULL;
cleanup:
    c->glDeleteFramebuffers(2, fbos);
    c->glDeleteTextures(2, textures);
    for (int i = 0; i < 2; ++i) {
        if (images[i]) {
            c->destroy_image(c->display, images[i]);
        }
    }
    c->eglMakeCurrent(c->display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
restore:
    if (!c->eglBindAPI(old_api) ||
        (old_context && !c->eglMakeCurrent(previous, old_draw, old_read, old_context))) {
        error = "could not restore the previous EGL context";
    }
    if (bo) {
        gbm_bo_destroy(bo);
    }
    if (!error) {
        *out_fd = fd;
    } else if (fd >= 0) {
        close(fd);
    }
    return error;
}

const char *weld_snapshot_cpu(struct copier *c, const struct source *s, uint8_t *dst) {
    struct gbm_bo *bo;
    if (s->modifier == implicit_layout) {
        if (s->count != 1 || s->planes[0].offset) {
            return "GBM cannot map this implicit multi-plane or offset input";
        }
        struct gbm_import_fd_data data = {.fd = s->planes[0].fd,
                                          .width = s->width,
                                          .height = s->height,
                                          .stride = s->planes[0].pitch,
                                          .format = s->format};
        bo = gbm_bo_import(c->gbm, GBM_BO_IMPORT_FD, &data, 0);
    } else {
        struct gbm_import_fd_modifier_data data = {.width = s->width,
                                                   .height = s->height,
                                                   .format = s->format,
                                                   .num_fds = s->count,
                                                   .modifier = s->modifier};
        for (int i = 0; i < s->count; ++i) {
            data.fds[i] = s->planes[i].fd;
            data.offsets[i] = s->planes[i].offset;
            data.strides[i] = s->planes[i].pitch;
        }
        bo = gbm_bo_import(c->gbm, GBM_BO_IMPORT_FD_MODIFIER, &data, 0);
    }
    if (!bo) {
        return "driver could not import the source for CPU mapping";
    }
    uint32_t pitch = 0;
    void *cookie = NULL;
    const uint8_t *data =
        gbm_bo_map(bo, 0, 0, s->width, s->height, GBM_BO_TRANSFER_READ, &pitch, &cookie);
    const size_t row = (size_t)s->width * 4;
    const char *error = "driver could not map the source as packed pixels";
    if (data && data != (void *)-1) {
        if (pitch >= row) {
            for (int y = 0; y < s->height; ++y) {
                memcpy(dst + (size_t)y * row, data + (size_t)y * pitch, row);
            }
            error = NULL;
        }
        gbm_bo_unmap(bo, cookie);
    }
    gbm_bo_destroy(bo);
    return error;
}

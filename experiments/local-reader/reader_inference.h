#pragma once
#ifdef __cplusplus
extern "C" {
#endif
typedef struct reader_job reader_job;
reader_job *reader_job_create(void);
void reader_job_cancel(reader_job *job);
int reader_job_generate(reader_job *job, const char *model_path, const char *system, const char *user);
const char *reader_job_result(reader_job *job);
const char *reader_job_error(reader_job *job);
void reader_job_destroy(reader_job *job);
#ifdef __cplusplus
}
#endif

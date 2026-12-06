import { Head, Link, router, useForm } from '@inertiajs/react';
import type { FormEvent, ReactNode } from 'react';

type User = {
    id: number;
    first_name: string;
    last_name: string;
    email: string;
    owner: boolean;
    photo: string | null;
    deleted_at: string | null;
};

type Props = { user: User };

type UserForm = {
    _method: 'put';
    first_name: string;
    last_name: string;
    email: string;
    password: string;
    owner: boolean;
    photo: File | null;
};

type TextField = 'first_name' | 'last_name' | 'email' | 'password';

export default function Edit({ user }: Props) {
    const form = useForm<UserForm>(`UsersEdit:${user.id}`, {
        _method: 'put',
        first_name: user.first_name,
        last_name: user.last_name,
        email: user.email,
        password: '',
        owner: user.owner,
        photo: null,
    });

    function update(event: FormEvent) {
        event.preventDefault();
        form.post(`/users/${user.id}`, {
            onSuccess: () => form.reset('password', 'photo'),
        });
    }

    function destroy() {
        if (confirm('Are you sure you want to delete this user?')) {
            router.delete(`/users/${user.id}`);
        }
    }

    function restore() {
        if (confirm('Are you sure you want to restore this user?')) {
            router.put(`/users/${user.id}/restore`);
        }
    }

    function textInput(field: TextField, label: string, type = 'text', autoComplete?: string) {
        return (
            <Field id={field} label={label} error={form.errors[field]}>
                <input
                    id={field}
                    type={type}
                    autoComplete={autoComplete}
                    className="form-input"
                    value={form.data[field]}
                    onChange={(event) => form.setData(field, event.target.value)}
                />
            </Field>
        );
    }

    return (
        <main>
            <Head title={`${form.data.first_name} ${form.data.last_name}`} />
            <div className="mb-8 flex max-w-3xl justify-start">
                <h1 className="text-3xl font-bold">
                    <Link className="text-indigo-400 hover:text-indigo-600" href="/users">
                        Users
                    </Link>
                    <span className="font-medium text-indigo-400">/</span> {form.data.first_name} {form.data.last_name}
                </h1>
                {user.photo && <img className="ml-4 block h-8 w-8 rounded-full" src={user.photo} alt="" />}
            </div>
            {user.deleted_at && (
                <div className="mb-6 flex max-w-3xl items-center justify-between rounded-sm bg-yellow-400 p-4">
                    <div className="text-sm text-yellow-800">This user has been deleted.</div>
                    <button
                        className="text-sm text-yellow-800 hover:underline"
                        tabIndex={-1}
                        type="button"
                        onClick={restore}
                    >
                        Restore
                    </button>
                </div>
            )}
            <div className="max-w-3xl overflow-hidden rounded-md bg-white shadow">
                <form onSubmit={update}>
                    <div className="-mr-6 -mb-8 flex flex-wrap p-8">
                        {textInput('first_name', 'First name')}
                        {textInput('last_name', 'Last name')}
                        {textInput('email', 'Email')}
                        {textInput('password', 'Password', 'password', 'new-password')}
                        <Field id="owner" label="Owner" error={form.errors.owner}>
                            <select
                                id="owner"
                                className="form-select"
                                value={String(form.data.owner)}
                                onChange={(event) => form.setData('owner', event.target.value === 'true')}
                            >
                                <option value="true">Yes</option>
                                <option value="false">No</option>
                            </select>
                        </Field>
                        <Field id="photo" label="Photo" error={form.errors.photo}>
                            <input
                                id="photo"
                                type="file"
                                accept="image/*"
                                className="form-input"
                                onChange={(event) => form.setData('photo', event.target.files?.[0] ?? null)}
                            />
                        </Field>
                    </div>
                    <div className="flex items-center border-t border-gray-100 bg-gray-50 px-8 py-4">
                        {!user.deleted_at && (
                            <button
                                className="text-red-600 hover:underline"
                                tabIndex={-1}
                                type="button"
                                onClick={destroy}
                            >
                                Delete User
                            </button>
                        )}
                        <button type="submit" className="btn-indigo ml-auto" disabled={form.processing}>
                            Update User
                        </button>
                    </div>
                </form>
            </div>
        </main>
    );
}

function Field({ id, label, error, children }: { id: string; label: string; error?: string; children: ReactNode }) {
    return (
        <div className="w-full pr-6 pb-8 lg:w-1/2">
            <label className="form-label" htmlFor={id}>
                {label}:
            </label>
            {children}
            {error && <div className="form-error">{error}</div>}
        </div>
    );
}
